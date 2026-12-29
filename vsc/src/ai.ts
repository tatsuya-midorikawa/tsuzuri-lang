import { ChildProcessWithoutNullStreams, spawn } from 'node:child_process';
import { constants as fsConstants } from 'node:fs';
import { lstat, mkdir, open, readFile, realpath, rename, stat, unlink } from 'node:fs/promises';
import * as os from 'node:os';
import * as path from 'node:path';
import * as vscode from 'vscode';
import { exists, runProcess } from './core';
import { Toolchain, toolchain } from './toolchain';
import { documentHasProject, projectFor, projectRootFor, reportError } from './workflow';

export interface McpToolResult {
	text: string;
	structured?: Record<string, unknown>;
	isError: boolean;
}

interface PendingRequest {
	resolve: (value: Record<string, unknown>) => void;
	reject: (error: Error) => void;
}

export interface McpServerConfig {
	command: string;
	args: string[];
	env: Record<string, string>;
}

/** Builds a portable stdio MCP server entry for external AI clients and `.vscode/mcp.json`. */
export function buildMcpServerConfig(compiler: string, root: string, cacheDir?: string): McpServerConfig {
	const env: Record<string, string> = {};
	if (cacheDir) { env.TSUZURI_CACHE_DIR = cacheDir; }
	return { command: compiler, args: ['mcp', '--root', root], env };
}

/** Strips JSONC comments (`//`, `/* ... *\/`) and trailing commas outside string literals so `JSON.parse` accepts valid VS Code config files. */
function stripJsonc(text: string): string {
	let out = '';
	let i = 0;
	let inString = false;
	let escaped = false;
	while (i < text.length) {
		const ch = text[i];
		const next = text[i + 1];
		if (inString) {
			out += ch;
			if (escaped) { escaped = false; }
			else if (ch === '\\') { escaped = true; }
			else if (ch === '"') { inString = false; }
			i++;
			continue;
		}
		if (ch === '"') {
			inString = true;
			out += ch;
			i++;
			continue;
		}
		if (ch === '/' && next === '/') {
			i += 2;
			while (i < text.length && text[i] !== '\n') { i++; }
			continue;
		}
		if (ch === '/' && next === '*') {
			i += 2;
			while (i + 1 < text.length && !(text[i] === '*' && text[i + 1] === '/')) { i++; }
			i = Math.min(i + 2, text.length);
			continue;
		}
		out += ch;
		i++;
	}
	// Remove trailing commas before `}` or `]` outside strings.
	let cleaned = '';
	inString = false;
	escaped = false;
	for (let j = 0; j < out.length; j++) {
		const ch = out[j];
		if (inString) {
			cleaned += ch;
			if (escaped) { escaped = false; }
			else if (ch === '\\') { escaped = true; }
			else if (ch === '"') { inString = false; }
			continue;
		}
		if (ch === '"') {
			inString = true;
			cleaned += ch;
			continue;
		}
		if (ch === ',') {
			let k = j + 1;
			while (k < out.length && /\s/.test(out[k])) { k++; }
			if (out[k] === '}' || out[k] === ']') { continue; }
		}
		cleaned += ch;
	}
	return cleaned;
}

interface JsoncToken {
	type: 'string' | 'punct' | 'other';
	start: number;
	end: number;
	value: string;
}

function tokenizeJsonc(text: string): JsoncToken[] {
	const tokens: JsoncToken[] = [];
	let i = 0;
	while (i < text.length) {
		const ch = text[i];
		if (/\s/.test(ch)) { i++; continue; }
		if (ch === '/' && text[i + 1] === '/') {
			i += 2;
			while (i < text.length && text[i] !== '\n') { i++; }
			continue;
		}
		if (ch === '/' && text[i + 1] === '*') {
			i += 2;
			while (i + 1 < text.length && !(text[i] === '*' && text[i + 1] === '/')) { i++; }
			i = Math.min(i + 2, text.length);
			continue;
		}
		if (ch === '"') {
			const start = i++;
			let esc = false;
			while (i < text.length) {
				if (esc) { esc = false; }
				else if (text[i] === '\\') { esc = true; }
				else if (text[i] === '"') { i++; break; }
				i++;
			}
			tokens.push({ type: 'string', start, end: i, value: text.slice(start, i) });
			continue;
		}
		if ('{}[]:,'.includes(ch)) {
			tokens.push({ type: 'punct', start: i, end: i + 1, value: ch });
			i++;
			continue;
		}
		const start = i;
		while (i < text.length && !/[\s{}[\]:,"/]/.test(text[i])) { i++; }
		tokens.push({ type: 'other', start, end: i, value: text.slice(start, i) });
	}
	return tokens;
}

function findMatchingBrace(tokens: JsoncToken[], openIdx: number): number {
	const open = tokens[openIdx]?.value;
	const close = open === '{' ? '}' : ']';
	let depth = 0;
	for (let i = openIdx; i < tokens.length; i++) {
		if (tokens[i].type === 'punct') {
			if (tokens[i].value === open) { depth++; }
			else if (tokens[i].value === close) {
				depth--;
				if (depth === 0) { return i; }
			}
		}
	}
	return -1;
}

function findObjectProperty(tokens: JsoncToken[], objOpen: number, objClose: number, key: string): { keyIdx: number; valStart: number; valEnd: number } | undefined {
	let i = objOpen + 1;
	while (i < objClose) {
		const tok = tokens[i];
		if (tok.type === 'punct' && tok.value === ',') { i++; continue; }
		if (tok.type !== 'string' || tokens[i + 1]?.value !== ':') { return undefined; }
		const valStart = i + 2;
		let valEnd = valStart;
		if (tokens[valStart]?.type === 'punct' && (tokens[valStart].value === '{' || tokens[valStart].value === '[')) {
			valEnd = findMatchingBrace(tokens, valStart);
			if (valEnd < 0) { return undefined; }
		}
		if (JSON.parse(tok.value) === key) {
			return { keyIdx: i, valStart, valEnd };
		}
		i = valEnd + 1;
	}
	return undefined;
}

function formatBlock(value: unknown, indent: string): string {
	return JSON.stringify(value, null, 2).replace(/\n/g, `\n${indent}`);
}

/** Merges the `tsuzuri` stdio server definition into an existing `.vscode/mcp.json` (JSON or JSONC), preserving comments and other server entries. */
export function mergeVscodeMcpJson(existingText: string | undefined, config: McpServerConfig): string {
	const entry = {
		type: 'stdio',
		command: config.command,
		args: config.args,
		...(Object.keys(config.env).length ? { env: config.env } : {}),
	};
	if (!existingText || existingText.trim().length === 0) {
		return `${JSON.stringify({ servers: { tsuzuri: entry } }, null, 2)}\n`;
	}
	// Validate JSONC syntax and top-level object shape first.
	const candidate = JSON.parse(stripJsonc(existingText)) as unknown;
	if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) {
		throw new Error('Existing .vscode/mcp.json must contain a JSON object.');
	}
	const parsed = candidate as Record<string, unknown>;
	if (parsed.servers !== undefined && (typeof parsed.servers !== 'object' || parsed.servers === null || Array.isArray(parsed.servers))) {
		throw new Error('Existing .vscode/mcp.json "servers" field must be a JSON object.');
	}
	const tokens = tokenizeJsonc(existingText);
	const rootOpen = tokens.findIndex(tok => tok.type === 'punct' && tok.value === '{');
	const rootClose = rootOpen >= 0 ? findMatchingBrace(tokens, rootOpen) : -1;
	if (rootOpen < 0 || rootClose < 0) {
		throw new Error('Existing .vscode/mcp.json must contain a JSON object.');
	}
	const serversProp = findObjectProperty(tokens, rootOpen, rootClose, 'servers');
	if (serversProp && tokens[serversProp.valStart]?.value === '{') {
		const srvOpen = serversProp.valStart;
		const srvClose = serversProp.valEnd;
		const existingTz = findObjectProperty(tokens, srvOpen, srvClose, 'tsuzuri');
		if (existingTz) {
			const start = tokens[existingTz.valStart].start;
			const end = tokens[existingTz.valEnd].end;
			return `${existingText.slice(0, start)}${formatBlock(entry, '    ')}${existingText.slice(end)}`;
		}
		const hasEntries = srvClose > srvOpen + 1;
		const prevTok = tokens[srvClose - 1];
		const needsComma = hasEntries && !(prevTok.type === 'punct' && prevTok.value === ',');
		const insertAt = hasEntries ? prevTok.end : tokens[srvOpen].end;
		const prefix = needsComma ? ',' : '';
		const body = `\n    "tsuzuri": ${formatBlock(entry, '    ')}`;
		const suffix = hasEntries ? '' : '\n  ';
		return `${existingText.slice(0, insertAt)}${prefix}${body}${suffix}${existingText.slice(insertAt)}`;
	}
	const hasProps = rootClose > rootOpen + 1;
	const prevTok = tokens[rootClose - 1];
	const needsComma = hasProps && !(prevTok.type === 'punct' && prevTok.value === ',');
	const insertAt = hasProps ? prevTok.end : tokens[rootOpen].end;
	const prefix = needsComma ? ',' : '';
	const body = `\n  "servers": {\n    "tsuzuri": ${formatBlock(entry, '    ')}\n  }`;
	const suffix = hasProps ? '' : '\n';
	return `${existingText.slice(0, insertAt)}${prefix}${body}${suffix}${existingText.slice(insertAt)}`;
}

/** Validates that `target` and its parent inside `allowedRoot` are non-symlinks, stages `content` in an exclusive sibling temp file preserving permissions, and replaces `target` on `commit()`. */
async function stageWriteNoFollow(
	allowedRoot: string,
	target: string,
	content: string,
): Promise<{ commit: () => Promise<void>; cleanup: () => Promise<void> }> {
	const canonicalRoot = await realpath(allowedRoot);
	const parent = path.dirname(target);
	const verifyParent = async () => {
		const parentStat = await lstat(parent);
		if (parentStat.isSymbolicLink() || !parentStat.isDirectory()) {
			throw new Error(`Refusing to write through symbolic link directory '${parent}'.`);
		}
		const canonicalParent = await realpath(parent);
		const relParent = path.relative(canonicalRoot, canonicalParent);
		if (relParent.startsWith('..') || path.isAbsolute(relParent)) {
			throw new Error(`Destination directory '${parent}' resolves outside '${allowedRoot}'.`);
		}
	};
	const inspectTarget = async (): Promise<number> => {
		try {
			const targetStat = await lstat(target);
			if (targetStat.isSymbolicLink() || !targetStat.isFile()) {
				throw new Error(`Refusing to overwrite symbolic link or non-file '${target}'.`);
			}
			return targetStat.mode & 0o777;
		} catch (error) {
			if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') { return 0o644; }
			throw error;
		}
	};
	await verifyParent();
	const mode = await inspectTarget();
	const tmpPath = path.join(parent, `.${path.basename(target)}.tmp-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`);
	const flags = fsConstants.O_WRONLY | fsConstants.O_CREAT | fsConstants.O_EXCL | (fsConstants.O_NOFOLLOW ?? 0);
	const handle = await open(tmpPath, flags, mode);
	try {
		await handle.writeFile(content, 'utf8');
	} catch (error) {
		await handle.close().catch(() => undefined);
		await unlink(tmpPath).catch(() => undefined);
		throw error;
	}
	await handle.close();
	let committed = false;
	return {
		async commit() {
			await verifyParent();
			await inspectTarget();
			await rename(tmpPath, target);
			committed = true;
		},
		async cleanup() {
			if (!committed) { await unlink(tmpPath).catch(() => undefined); }
		},
	};
}

async function writeFileNoFollow(allowedRoot: string, target: string, content: string): Promise<void> {
	const staged = await stageWriteNoFollow(allowedRoot, target, content);
	try {
		await staged.commit();
	} finally {
		await staged.cleanup();
	}
}

/** Regenerates `AGENTS.md` and `llms.txt` in `root` using the bundled compiler's `tsuzuri guide`. */
export async function refreshAgentFiles(compiler: string, env: NodeJS.ProcessEnv, root: string): Promise<{ agentsPath: string; llmsPath: string }> {
	const [agents, llms] = await Promise.all([
		runProcess(compiler, ['guide', '--agents', root], { cwd: os.tmpdir(), env, timeout: 30000 }),
		runProcess(compiler, ['guide', '--llms-txt', root], { cwd: os.tmpdir(), env, timeout: 30000 }),
	]);
	if (agents.code !== 0) { throw new Error((agents.stderr || agents.stdout).trim() || 'tsuzuri guide --agents failed.'); }
	if (llms.code !== 0) { throw new Error((llms.stderr || llms.stdout).trim() || 'tsuzuri guide --llms-txt failed.'); }
	const agentsPath = path.join(root, 'AGENTS.md');
	const llmsPath = path.join(root, 'llms.txt');
	let stagedAgents: { commit: () => Promise<void>; cleanup: () => Promise<void> } | undefined;
	let stagedLlms: { commit: () => Promise<void>; cleanup: () => Promise<void> } | undefined;
	try {
		stagedAgents = await stageWriteNoFollow(root, agentsPath, agents.stdout);
		stagedLlms = await stageWriteNoFollow(root, llmsPath, llms.stdout);
		await stagedAgents.commit();
		try {
			await stagedLlms.commit();
		} catch (error) {
			throw new Error(`AGENTS.md was updated, but replacing llms.txt failed: ${error instanceof Error ? error.message : String(error)}`);
		}
	} finally {
		await Promise.all([stagedAgents?.cleanup(), stagedLlms?.cleanup()]);
	}
	return { agentsPath, llmsPath };
}

const INIT_TIMEOUT_MS = 15_000;

interface WorkerState {
	child: ChildProcessWithoutNullStreams;
	ready: Promise<void>;
	pending: Map<number, PendingRequest>;
	buffer: string;
	closed: boolean;
}

/**
 * Resident stdio JSON-RPC client for one `tsuzuri mcp --root <root>` process.
 * Keeps the compiler's `ResidentState`, shared standard-library KG, and pre-indexed `ViewFindIndex`
 * warm in memory across tool invocations so VS Code Language Model Tools answer in sub-millisecond time.
 */
export class McpSession {
	private worker: WorkerState | undefined;
	private nextId = 1;
	private inFlight = 0;
	private disposed = false;

	constructor(
		private readonly compiler: string,
		readonly root: string,
		private readonly env: NodeJS.ProcessEnv,
		private readonly clientVersion: string,
		private readonly log: (line: string) => void = () => undefined,
		private readonly baseArgs: readonly string[] = [],
	) {}

	/** Whether this session currently has an active or reserved in-flight tool invocation. */
	get busy(): boolean {
		return this.inFlight > 0;
	}

	/** Reserves this session before an asynchronous invocation starts so LRU eviction cannot dispose it mid-acquisition. */
	reserve(): () => void {
		this.inFlight++;
		let released = false;
		return () => {
			if (!released) {
				released = true;
				this.inFlight--;
			}
		};
	}

	/** Starts and initializes the MCP worker eagerly so the std KG and type index pre-warm before the first tool call. */
	warm(): Promise<void> {
		if (this.disposed) { return Promise.resolve(); }
		return this.ensureWorker().then(worker => worker.ready).catch(error => {
			this.log(`Tsuzuri MCP warm-up skipped: ${String(error)}`);
		});
	}

	private ensureWorker(): Promise<WorkerState> {
		if (this.disposed) { return Promise.reject(new Error('Tsuzuri MCP session is closed.')); }
		if (this.worker && !this.worker.closed && this.worker.child.exitCode === null && !this.worker.child.killed) {
			return Promise.resolve(this.worker);
		}
		this.closeWorker(this.worker, new Error('Tsuzuri MCP worker restarted.'));
		const child = spawn(this.compiler, [...this.baseArgs, 'mcp', '--root', this.root], {
			cwd: os.tmpdir(),
			env: this.env,
			stdio: ['pipe', 'pipe', 'pipe'],
			windowsHide: true,
		});
		const state: WorkerState = {
			child,
			ready: Promise.resolve(),
			pending: new Map(),
			buffer: '',
			closed: false,
		};
		this.worker = state;
		const failWorker = (reason: Error) => {
			if (state.closed) { return; }
			state.closed = true;
			if (this.worker === state) {
				this.worker = undefined;
			}
			for (const [, waiter] of state.pending) { waiter.reject(reason); }
			state.pending.clear();
		};
		child.stdout.setEncoding('utf8');
		child.stdout.on('data', (chunk: string) => this.onData(state, chunk));
		child.stderr.setEncoding('utf8');
		child.stderr.on('data', (chunk: string) => {
			const trimmed = chunk.trim();
			if (trimmed) { this.log(`tsuzuri mcp [${path.basename(this.root)}]: ${trimmed}`); }
		});
		child.stdin.on('error', error => failWorker(error instanceof Error ? error : new Error(String(error))));
		child.on('error', error => failWorker(error));
		child.on('exit', (code, signal) => {
			failWorker(new Error(`Tsuzuri MCP server exited (${signal ? `signal ${signal}` : `code ${code}`}).`));
		});
		const initPromise = this.sendRequest(state, 'initialize', {
			protocolVersion: '2025-06-18',
			capabilities: {},
			clientInfo: { name: 'tsuzuri-vscode', version: this.clientVersion },
		}).then(() => {
			this.sendNotification(state, 'notifications/initialized', {});
		});
		state.ready = new Promise<void>((resolve, reject) => {
			const timer = setTimeout(() => {
				const err = new Error('Tsuzuri MCP server initialization timed out.');
				this.closeWorker(state, err);
				reject(err);
			}, INIT_TIMEOUT_MS);
			timer.unref?.();
			initPromise.then(
				() => { clearTimeout(timer); resolve(); },
				error => {
					clearTimeout(timer);
					const err = error instanceof Error ? error : new Error(String(error));
					this.closeWorker(state, err);
					reject(err);
				},
			);
		});
		// Prevent unhandled rejection if warm() wasn't awaited before a failure.
		state.ready.catch(() => undefined);
		return Promise.resolve(state);
	}

	private onData(state: WorkerState, chunk: string) {
		state.buffer += chunk;
		for (;;) {
			const newline = state.buffer.indexOf('\n');
			if (newline < 0) { break; }
			const line = state.buffer.slice(0, newline).trim();
			state.buffer = state.buffer.slice(newline + 1);
			if (!line) { continue; }
			try {
				const message = JSON.parse(line) as { id?: number; result?: Record<string, unknown>; error?: { code?: number; message?: string } };
				if (typeof message.id !== 'number') { continue; }
				const waiter = state.pending.get(message.id);
				if (!waiter) { continue; }
				state.pending.delete(message.id);
				if (message.error) {
					waiter.reject(new Error(message.error.message ?? `MCP error ${message.error.code ?? -1}`));
				} else {
					waiter.resolve(message.result ?? {});
				}
			} catch (error) {
				this.log(`Tsuzuri MCP invalid JSON line: ${String(error)}`);
			}
		}
	}

	private sendNotification(state: WorkerState, method: string, params: Record<string, unknown>) {
		if (state.closed || state.child.stdin.destroyed || !state.child.stdin.writable) { return; }
		state.child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
	}

	private sendRequest(
		state: WorkerState,
		method: string,
		params: Record<string, unknown>,
		token?: vscode.CancellationToken,
	): Promise<Record<string, unknown>> {
		if (token?.isCancellationRequested) {
			return Promise.reject(new Error('Request cancelled.'));
		}
		if (state.closed) {
			return Promise.reject(new Error('Tsuzuri MCP server is not running.'));
		}
		const id = this.nextId++;
		return new Promise((resolve, reject) => {
			let cancellation: vscode.Disposable | undefined;
			const settle = (fn: () => void) => {
				cancellation?.dispose();
				fn();
			};
			state.pending.set(id, {
				resolve: value => settle(() => resolve(value)),
				reject: error => settle(() => reject(error)),
			});
			cancellation = token?.onCancellationRequested(() => {
				if (state.pending.delete(id)) {
					this.sendNotification(state, 'notifications/cancelled', { requestId: id });
					settle(() => reject(new Error('Request cancelled.')));
				}
			});
			try {
				state.child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`, error => {
					if (error && state.pending.delete(id)) {
						settle(() => reject(error));
					}
				});
			} catch (error) {
				if (state.pending.delete(id)) {
					settle(() => reject(error instanceof Error ? error : new Error(String(error))));
				}
			}
		});
	}

	private awaitReady(state: WorkerState, token?: vscode.CancellationToken): Promise<void> {
		if (!token) { return state.ready; }
		if (token.isCancellationRequested) { return Promise.reject(new Error('Request cancelled.')); }
		return new Promise<void>((resolve, reject) => {
			let done = false;
			const disp = token.onCancellationRequested(() => {
				if (done) { return; }
				done = true;
				disp.dispose();
				reject(new Error('Request cancelled.'));
			});
			state.ready.then(
				() => {
					if (done) { return; }
					done = true;
					disp.dispose();
					resolve();
				},
				error => {
					if (done) { return; }
					done = true;
					disp.dispose();
					reject(error);
				},
			);
		});
	}

	async callTool(name: string, args: Record<string, unknown>, token?: vscode.CancellationToken): Promise<McpToolResult> {
		if (token?.isCancellationRequested) { throw new Error('Request cancelled.'); }
		this.inFlight++;
		try {
			const state = await this.ensureWorker();
			await this.awaitReady(state, token);
			if (state.closed) { throw new Error('Tsuzuri MCP server is not running.'); }
			const result = await this.sendRequest(state, 'tools/call', { name, arguments: args }, token);
			const parts = Array.isArray(result.content) ? result.content as { type?: string; text?: string }[] : [];
			const text = parts.filter(part => part?.type === 'text' && typeof part.text === 'string').map(part => part.text!).join('\n');
			const structured = result.structuredContent && typeof result.structuredContent === 'object'
				? result.structuredContent as Record<string, unknown>
				: undefined;
			return { text, structured, isError: result.isError === true };
		} finally {
			this.inFlight--;
		}
	}

	private closeWorker(state: WorkerState | undefined, reason: Error) {
		if (!state) { return; }
		if (this.worker === state) {
			this.worker = undefined;
		}
		state.closed = true;
		for (const [, waiter] of state.pending) { waiter.reject(reason); }
		state.pending.clear();
		try { state.child.stdin.end(); } catch { /* ignore */ }
		if (state.child.exitCode === null && !state.child.killed) {
			try { state.child.kill(); } catch { /* ignore */ }
		}
	}

	dispose() {
		this.disposed = true;
		this.closeWorker(this.worker, new Error('Tsuzuri MCP session disposed.'));
	}
}

const MAX_RESIDENT_SESSIONS = 8;

/** Manages warm resident `McpSession` instances keyed by canonical project root. */
export class McpPool {
	private readonly sessions = new Map<string, { key: string; session: McpSession }>();
	private readonly warmedStdCaches = new Set<string>();
	private readonly inFlightStdWarms = new Set<string>();
	private readonly backgroundWarmers = new Set<ChildProcessWithoutNullStreams>();
	private readonly rootEpochs = new Map<string, number>();
	private poolEpoch = 0;
	private disposed = false;

	constructor(
		private readonly resolveTools: (root: string) => Promise<Toolchain>,
		private readonly clientVersion: string,
		private readonly log: (line: string) => void = () => undefined,
	) {}

	private epochOf(root: string): number {
		return this.rootEpochs.get(root) ?? 0;
	}

	private async compilerIdentity(compiler: string): Promise<string> {
		try {
			const info = await stat(compiler);
			return `${compiler}\0${info.size}\0${info.mtimeMs}`;
		} catch {
			return compiler;
		}
	}

	/** Ensures `<TSUZURI_CACHE_DIR>/kg-std` is fresh for the running compiler generation once in the background. */
	private ensureStdCacheWarm(tools: Toolchain, compilerKey: string) {
		if (this.disposed) { return; }
		const cacheDir = tools.env.TSUZURI_CACHE_DIR;
		if (!cacheDir) { return; }
		const stampKey = `${compilerKey}\0${cacheDir}`;
		if (this.warmedStdCaches.has(stampKey) || this.inFlightStdWarms.has(stampKey)) { return; }
		this.inFlightStdWarms.add(stampKey);
		const child = spawn(tools.compiler, ['kg', 'build', '--std'], {
			cwd: os.tmpdir(),
			env: tools.env,
			stdio: ['pipe', 'pipe', 'pipe'],
			windowsHide: true,
		});
		this.backgroundWarmers.add(child);
		child.on('exit', code => {
			this.backgroundWarmers.delete(child);
			this.inFlightStdWarms.delete(stampKey);
			if (code === 0) { this.warmedStdCaches.add(stampKey); }
		});
		child.on('error', () => {
			this.backgroundWarmers.delete(child);
			this.inFlightStdWarms.delete(stampKey);
		});
		try { child.stdin.end(); } catch { /* ignore */ }
	}

	private evictIdleIfNeeded(keepRoot: string): boolean {
		while (this.sessions.size > MAX_RESIDENT_SESSIONS) {
			let evicted = false;
			for (const [candidateRoot, entry] of this.sessions) {
				if (candidateRoot === keepRoot || entry.session.busy) { continue; }
				this.sessions.delete(candidateRoot);
				entry.session.dispose();
				evicted = true;
				break;
			}
			if (!evicted) { return false; }
		}
		return true;
	}

	private async sessionFor(root: string, speculative: boolean): Promise<{ session: McpSession; release?: () => void } | undefined> {
		if (this.disposed) { return undefined; }
		const pEpoch = this.poolEpoch;
		const rEpoch = this.epochOf(root);
		const tools = await this.resolveTools(root);
		const compilerKey = await this.compilerIdentity(tools.compiler);
		if (this.disposed || this.poolEpoch !== pEpoch || this.epochOf(root) !== rEpoch) {
			return undefined;
		}
		this.ensureStdCacheWarm(tools, compilerKey);
		const key = `${compilerKey}\0${tools.env.TSUZURI_CACHE_DIR ?? ''}`;
		const existing = this.sessions.get(root);
		if (existing && existing.key === key) {
			// Refresh LRU order.
			this.sessions.delete(root);
			this.sessions.set(root, existing);
			return { session: existing.session, release: speculative ? undefined : existing.session.reserve() };
		}
		if (speculative && !existing && this.sessions.size >= MAX_RESIDENT_SESSIONS) {
			const hasIdle = [...this.sessions.values()].some(entry => !entry.session.busy);
			if (!hasIdle) { return undefined; }
		}
		existing?.session.dispose();
		const session = new McpSession(tools.compiler, root, tools.env, this.clientVersion, this.log);
		const release = speculative ? undefined : session.reserve();
		this.sessions.set(root, { key, session });
		this.evictIdleIfNeeded(root);
		return { session, release };
	}

	warm(root: string) {
		void this.sessionFor(root, true)
			.then(acquired => acquired?.session.warm())
			.catch(error => this.log(`Tsuzuri MCP warm failed for ${root}: ${String(error)}`));
	}

	async callTool(root: string, name: string, args: Record<string, unknown>, token?: vscode.CancellationToken): Promise<McpToolResult> {
		const acquired = await this.sessionFor(root, false);
		if (!acquired) { throw new Error('Tsuzuri MCP session was reset before the call could start.'); }
		try {
			return await acquired.session.callTool(name, args, token);
		} finally {
			acquired.release?.();
			this.evictIdleIfNeeded(root);
		}
	}

	stop(root: string) {
		this.rootEpochs.set(root, this.epochOf(root) + 1);
		const entry = this.sessions.get(root);
		if (!entry) { return; }
		this.sessions.delete(root);
		entry.session.dispose();
	}

	private clearSessions() {
		this.poolEpoch++;
		this.rootEpochs.clear();
		for (const { session } of this.sessions.values()) { session.dispose(); }
		this.sessions.clear();
		for (const child of this.backgroundWarmers) {
			try { child.kill(); } catch { /* ignore */ }
		}
		this.backgroundWarmers.clear();
		this.inFlightStdWarms.clear();
	}

	reset() {
		this.disposed = false;
		this.clearSessions();
	}

	dispose() {
		this.disposed = true;
		this.clearSessions();
	}
}

interface ToolSpec {
	vsName: string;
	mcpName: string;
	message: (input: Record<string, unknown>) => string;
}

const TOOL_SPECS: readonly ToolSpec[] = [
	{ vsName: 'tsuzuri_guide', mcpName: 'tz_guide', message: input => `Reading Tsuzuri guide${typeof input.topic === 'string' ? ` (${input.topic})` : ''}` },
	{ vsName: 'tsuzuri_check', mcpName: 'tz_check', message: input => `Type-checking Tsuzuri${typeof input.path === 'string' && input.path ? ` (${input.path})` : ''}` },
	{ vsName: 'tsuzuri_explain', mcpName: 'tz_explain', message: input => `Explaining Tsuzuri diagnostic ${String(input.query ?? '')}` },
	{ vsName: 'tsuzuri_find', mcpName: 'tz_find', message: input => `Searching Tsuzuri declarations by type ${String(input.query ?? '')}` },
	{ vsName: 'tsuzuri_symbol', mcpName: 'tz_symbol', message: input => `Inspecting Tsuzuri symbol ${String(input.id ?? '')}` },
	{ vsName: 'tsuzuri_brief', mcpName: 'tz_brief', message: input => `Loading Tsuzuri brief${typeof input.id === 'string' ? ` (${input.id})` : ''}` },
	{ vsName: 'tsuzuri_search', mcpName: 'tz_search', message: input => `Searching Tsuzuri declarations for ${String(input.query ?? '')}` },
	{ vsName: 'tsuzuri_callers', mcpName: 'tz_callers', message: input => `Finding callers of ${String(input.id ?? '')}` },
	{ vsName: 'tsuzuri_fix_plan', mcpName: 'tz_fix_plan', message: () => 'Computing Tsuzuri compiler fix plan' },
];

async function canonicalize(target: string): Promise<string> {
	return realpath(target).catch(() => path.resolve(target));
}

async function discoverActiveRoots(): Promise<string[]> {
	const found = new Set<string>();
	for (const document of vscode.workspace.textDocuments) {
		if (document.languageId === 'tsuzuri' && document.uri.scheme === 'file') {
			const root = await projectRootFor(document.uri).catch(() => undefined);
			if (root && await documentHasProject(document.uri, root, document).catch(() => false)) {
				found.add(root.root);
			}
		}
	}
	for (const folder of vscode.workspace.workspaceFolders ?? []) {
		if (await exists(path.join(folder.uri.fsPath, 'Main.tz')) || await exists(path.join(folder.uri.fsPath, 'Tsuzuri.toml'))
			|| vscode.workspace.getConfiguration('tsuzuri', folder.uri).get<string>('projectPath')) {
			const root = await projectFor(folder.uri).catch(() => undefined);
			if (root) { found.add(root); }
		}
	}
	return [...found].sort();
}

/** Resolves a language model tool's target project root, restricting explicit `project` arguments to opened or configured workspace roots. */
export async function resolveToolRoot(projectArg: unknown): Promise<string> {
	const allowedRoots = await discoverActiveRoots();
	if (typeof projectArg === 'string' && projectArg.trim().length > 0) {
		const trimmed = projectArg.trim();
		const base = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
		const resolved = path.isAbsolute(trimmed) ? trimmed : (base ? path.resolve(base, trimmed) : path.resolve(trimmed));
		const candidate = await projectFor(vscode.Uri.file(resolved));
		const canonicalCandidate = await canonicalize(candidate);
		const canonicalAllowed = await Promise.all(allowedRoots.map(async root => ({ root, real: await canonicalize(root) })));
		const match = canonicalAllowed.find(entry => entry.real === canonicalCandidate);
		if (!match) {
			throw new Error(`Project '${trimmed}' is not an opened or configured Tsuzuri project in this workspace.`);
		}
		return match.root;
	}
	const active = vscode.window.activeTextEditor?.document;
	if (active?.languageId === 'tsuzuri' && active.uri.scheme === 'file') {
		const activeRoot = await projectRootFor(active.uri).catch(() => undefined);
		if (activeRoot && await documentHasProject(active.uri, activeRoot, active).catch(() => false)) {
			return activeRoot.root;
		}
	}
	if (allowedRoots.length > 0) { return allowedRoots[0]; }
	throw new Error('No opened or configured Tsuzuri project was found in this workspace. Open a .tz file or configure tsuzuri.projectPath first.');
}

export function registerAi(context: vscode.ExtensionContext, output: vscode.OutputChannel) {
	const clientVersion = typeof context.extension?.packageJSON?.version === 'string'
		? context.extension.packageJSON.version
		: '0.0.0';
	const pool = new McpPool(
		root => toolchain(context, vscode.Uri.file(root)),
		clientVersion,
		line => output.appendLine(line),
	);
	const didChangeServers = new vscode.EventEmitter<void>();
	let lastRootsKey = '';
	const refreshDefinitionsIfChanged = () => {
		void discoverActiveRoots().then(roots => {
			const key = roots.join('\0');
			if (key !== lastRootsKey) {
				lastRootsKey = key;
				didChangeServers.fire();
			}
		}).catch(() => undefined);
	};
	context.subscriptions.push(
		didChangeServers,
		new vscode.Disposable(() => pool.dispose()),
		...(typeof vscode.workspace.onDidOpenTextDocument === 'function' ? [
			vscode.workspace.onDidOpenTextDocument(doc => {
				if (doc.languageId === 'tsuzuri' && doc.uri.scheme === 'file') { refreshDefinitionsIfChanged(); }
			}),
		] : []),
		...(typeof vscode.workspace.onDidCloseTextDocument === 'function' ? [
			vscode.workspace.onDidCloseTextDocument(doc => {
				if (doc.languageId === 'tsuzuri' && doc.uri.scheme === 'file') { refreshDefinitionsIfChanged(); }
			}),
		] : []),
	);

	if (vscode.lm && typeof vscode.lm.registerMcpServerDefinitionProvider === 'function' && typeof vscode.McpStdioServerDefinition === 'function') {
		context.subscriptions.push(vscode.lm.registerMcpServerDefinitionProvider('tsuzuri.mcp', {
			onDidChangeMcpServerDefinitions: didChangeServers.event,
			async provideMcpServerDefinitions() {
				const roots = await discoverActiveRoots();
				lastRootsKey = roots.join('\0');
				const definitions: vscode.McpStdioServerDefinition[] = [];
				for (const root of roots) {
					try {
						const tools = await toolchain(context, vscode.Uri.file(root));
						const label = roots.length > 1 ? `Tsuzuri (${path.basename(root)})` : 'Tsuzuri';
						const env: Record<string, string | number | null> = {};
						if (tools.env.TSUZURI_CACHE_DIR) { env.TSUZURI_CACHE_DIR = tools.env.TSUZURI_CACHE_DIR; }
						const def = new vscode.McpStdioServerDefinition(label, tools.compiler, ['mcp', '--root', root], env, clientVersion);
						def.cwd = vscode.Uri.file(os.tmpdir());
						definitions.push(def);
					} catch (error) {
						output.appendLine(`Tsuzuri MCP server definition skipped for ${root}: ${String(error)}`);
					}
				}
				return definitions;
			},
		}));
	}

	if (vscode.lm && typeof vscode.lm.registerTool === 'function') {
		for (const spec of TOOL_SPECS) {
			context.subscriptions.push(vscode.lm.registerTool<Record<string, unknown>>(spec.vsName, {
				prepareInvocation(options) {
					return { invocationMessage: spec.message(options.input ?? {}) };
				},
				async invoke(options, token) {
					const rawInput = options.input && typeof options.input === 'object' ? { ...options.input } : {};
					const projectArg = rawInput.project;
					delete rawInput.project;
					const root = await resolveToolRoot(projectArg);
					const response = await pool.callTool(root, spec.mcpName, rawInput, token);
					if (response.isError) { throw new Error(response.text || `${spec.mcpName} failed.`); }
					return new vscode.LanguageModelToolResult([new vscode.LanguageModelTextPart(response.text)]);
				},
			}));
		}
	}

	context.subscriptions.push(vscode.commands.registerCommand('tsuzuri.configureAi', async (resource?: vscode.Uri) => {
		try {
			const root = await projectFor(resource);
			const tools = await toolchain(context, vscode.Uri.file(root));
			const config = buildMcpServerConfig(tools.compiler, root, tools.env.TSUZURI_CACHE_DIR);
			const choice = await vscode.window.showQuickPick([
				{ label: 'Copy MCP Server JSON', description: 'Copy stdio MCP configuration for Claude Code, Cursor, or other clients' },
				{ label: 'Write .vscode/mcp.json', description: 'Add or update the Tsuzuri MCP server in workspace .vscode/mcp.json' },
				{ label: 'Update AGENTS.md and llms.txt', description: 'Refresh AI agent guide files to match the bundled Tsuzuri compiler' },
			], { title: 'Tsuzuri: Configure AI Agents' });
			if (!choice) { return; }
			if (choice.label === 'Copy MCP Server JSON') {
				const snippet = `${JSON.stringify({ mcpServers: { tsuzuri: config } }, null, 2)}\n`;
				await vscode.env.clipboard.writeText(snippet);
				void vscode.window.showInformationMessage('Copied Tsuzuri MCP server configuration to the clipboard.');
			} else if (choice.label === 'Write .vscode/mcp.json') {
				const folder = vscode.workspace.getWorkspaceFolder(vscode.Uri.file(root))?.uri.fsPath ?? root;
				const vscodeDir = path.join(folder, '.vscode');
				const target = path.join(vscodeDir, 'mcp.json');
				const canonicalTarget = await canonicalize(target);
				const dirty = vscode.workspace.textDocuments.find(
					doc => doc.uri.scheme === 'file' && doc.isDirty && path.resolve(doc.uri.fsPath) === path.resolve(target),
				) ?? vscode.workspace.textDocuments.find(
					doc => doc.uri.scheme === 'file' && doc.isDirty && path.resolve(doc.uri.fsPath) === canonicalTarget,
				);
				if (dirty) {
					void vscode.window.showWarningMessage('Save your unsaved changes in .vscode/mcp.json before running Tsuzuri: Configure AI Agents.');
					return;
				}
				try {
					const dirStat = await lstat(vscodeDir);
					if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) {
						throw new Error(`Refusing to write through symbolic link directory '${vscodeDir}'.`);
					}
				} catch (error) {
					if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') {
						await mkdir(vscodeDir, { recursive: true });
					} else {
						throw error;
					}
				}
				let existing: string | undefined;
				try {
					const targetStat = await lstat(target);
					if (targetStat.isSymbolicLink() || !targetStat.isFile()) {
						throw new Error(`Refusing to read or overwrite symbolic link '${target}'.`);
					}
					existing = await readFile(target, 'utf8');
				} catch (error) {
					if ((error as NodeJS.ErrnoException)?.code !== 'ENOENT') { throw error; }
				}
				await writeFileNoFollow(folder, target, mergeVscodeMcpJson(existing, config));
				const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(target));
				await vscode.window.showTextDocument(doc);
			} else {
				const existingFiles: string[] = [];
				if (await exists(path.join(root, 'AGENTS.md'))) { existingFiles.push('AGENTS.md'); }
				if (await exists(path.join(root, 'llms.txt'))) { existingFiles.push('llms.txt'); }
				if (existingFiles.length > 0) {
					const answer = await vscode.window.showWarningMessage(
						`Replace existing ${existingFiles.join(' and ')} with templates for the bundled Tsuzuri compiler?`,
						{ modal: true },
						'Replace',
					);
					if (answer !== 'Replace') { return; }
				}
				const { agentsPath } = await refreshAgentFiles(tools.compiler, tools.env, root);
				const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(agentsPath));
				await vscode.window.showTextDocument(doc);
				void vscode.window.showInformationMessage('Updated AGENTS.md and llms.txt for the current Tsuzuri compiler.');
			}
		} catch (error) { reportError(error, output); }
	}));

	return {
		pool,
		warm: (root: string) => pool.warm(root),
		stop: (root: string) => { pool.stop(root); didChangeServers.fire(); },
		reroot: () => didChangeServers.fire(),
		restart: () => { pool.reset(); didChangeServers.fire(); },
		dispose: () => pool.dispose(),
	};
}
