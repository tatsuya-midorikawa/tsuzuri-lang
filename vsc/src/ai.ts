import { ChildProcessWithoutNullStreams, spawn } from 'node:child_process';
import { constants as fsConstants } from 'node:fs';
import { lstat, mkdir, open, readFile, readlink, realpath, rename, stat, symlink, unlink } from 'node:fs/promises';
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

/** Builds a global stdio MCP server entry whose project root defaults to each CLI session's working directory. */
export function buildGlobalMcpServerConfig(command: string, cacheDir?: string): McpServerConfig {
	const env: Record<string, string> = {};
	if (cacheDir) { env.TSUZURI_CACHE_DIR = cacheDir; }
	return { command, args: ['mcp'], env };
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

interface JsoncObjectProperty {
	key: string;
	keyIdx: number;
	valStart: number;
	valEnd: number;
	commaIdx?: number;
}

function listObjectProperties(tokens: JsoncToken[], objOpen: number, objClose: number): JsoncObjectProperty[] | undefined {
	const props: JsoncObjectProperty[] = [];
	let i = objOpen + 1;
	while (i < objClose) {
		const keyIdx = i;
		const tok = tokens[keyIdx];
		if (tok.type !== 'string' || tokens[keyIdx + 1]?.type !== 'punct' || tokens[keyIdx + 1]?.value !== ':') { return undefined; }
		const valStart = keyIdx + 2;
		if (valStart >= objClose) { return undefined; }
		let valEnd = valStart;
		if (tokens[valStart].type === 'punct' && (tokens[valStart].value === '{' || tokens[valStart].value === '[')) {
			valEnd = findMatchingBrace(tokens, valStart);
			if (valEnd < 0 || valEnd >= objClose) { return undefined; }
		}
		const nextIdx = valEnd + 1;
		let commaIdx: number | undefined;
		if (nextIdx < objClose) {
			if (tokens[nextIdx].type !== 'punct' || tokens[nextIdx].value !== ',') { return undefined; }
			commaIdx = nextIdx;
			i = nextIdx + 1;
		} else {
			i = nextIdx;
		}
		props.push({ key: JSON.parse(tok.value) as string, keyIdx, valStart, valEnd, commaIdx });
	}
	return props;
}

function findObjectProperty(tokens: JsoncToken[], objOpen: number, objClose: number, key: string): JsoncObjectProperty | undefined {
	return listObjectProperties(tokens, objOpen, objClose)?.find(prop => prop.key === key);
}

function formatBlock(value: unknown, indent: string): string {
	return JSON.stringify(value, null, 2).replace(/\n/g, `\n${indent}`);
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function mergeJsoncServerEntry(
	existingText: string | undefined,
	containerKey: string,
	serverKey: string,
	entry: Record<string, unknown>,
	fileLabel: string,
): string {
	if (!existingText || existingText.trim().length === 0) {
		return `${JSON.stringify({ [containerKey]: { [serverKey]: entry } }, null, 2)}\n`;
	}
	const candidate = JSON.parse(stripJsonc(existingText)) as unknown;
	if (!isPlainObject(candidate)) {
		throw new Error(`Existing ${fileLabel} must contain a JSON object.`);
	}
	if (candidate[containerKey] !== undefined && !isPlainObject(candidate[containerKey])) {
		throw new Error(`Existing ${fileLabel} "${containerKey}" field must be a JSON object.`);
	}
	const tokens = tokenizeJsonc(existingText);
	const rootOpen = tokens.findIndex(tok => tok.type === 'punct' && tok.value === '{');
	const rootClose = rootOpen >= 0 ? findMatchingBrace(tokens, rootOpen) : -1;
	if (rootOpen < 0 || rootClose < 0) {
		throw new Error(`Existing ${fileLabel} must contain a JSON object.`);
	}
	const serversProp = findObjectProperty(tokens, rootOpen, rootClose, containerKey);
	if (serversProp && tokens[serversProp.valStart]?.value === '{') {
		const srvOpen = serversProp.valStart;
		const srvClose = serversProp.valEnd;
		const existingServer = findObjectProperty(tokens, srvOpen, srvClose, serverKey);
		if (existingServer) {
			const start = tokens[existingServer.valStart].start;
			const end = tokens[existingServer.valEnd].end;
			return `${existingText.slice(0, start)}${formatBlock(entry, '    ')}${existingText.slice(end)}`;
		}
		const hasEntries = srvClose > srvOpen + 1;
		const prevTok = tokens[srvClose - 1];
		const needsComma = hasEntries && !(prevTok.type === 'punct' && prevTok.value === ',');
		const insertAt = hasEntries ? prevTok.end : tokens[srvOpen].end;
		const prefix = needsComma ? ',' : '';
		const body = `\n    ${JSON.stringify(serverKey)}: ${formatBlock(entry, '    ')}`;
		const suffix = hasEntries ? '' : '\n  ';
		return `${existingText.slice(0, insertAt)}${prefix}${body}${suffix}${existingText.slice(insertAt)}`;
	}
	const hasProps = rootClose > rootOpen + 1;
	const prevTok = tokens[rootClose - 1];
	const needsComma = hasProps && !(prevTok.type === 'punct' && prevTok.value === ',');
	const insertAt = hasProps ? prevTok.end : tokens[rootOpen].end;
	const prefix = needsComma ? ',' : '';
	const body = `\n  ${JSON.stringify(containerKey)}: {\n    ${JSON.stringify(serverKey)}: ${formatBlock(entry, '    ')}\n  }`;
	const suffix = hasProps ? '' : '\n';
	return `${existingText.slice(0, insertAt)}${prefix}${body}${suffix}${existingText.slice(insertAt)}`;
}

function removeJsoncServerEntry(
	existingText: string,
	containerKey: string,
	serverKey: string,
	fileLabel: string,
): { text: string; changed: boolean } {
	if (existingText.trim().length === 0) {
		return { text: existingText, changed: false };
	}
	const candidate = JSON.parse(stripJsonc(existingText)) as unknown;
	if (!isPlainObject(candidate)) {
		throw new Error(`Existing ${fileLabel} must contain a JSON object.`);
	}
	const tokens = tokenizeJsonc(existingText);
	const rootOpen = tokens.findIndex(tok => tok.type === 'punct' && tok.value === '{');
	const rootClose = rootOpen >= 0 ? findMatchingBrace(tokens, rootOpen) : -1;
	if (rootOpen < 0 || rootClose < 0) {
		throw new Error(`Existing ${fileLabel} must contain a JSON object.`);
	}
	const serversProp = findObjectProperty(tokens, rootOpen, rootClose, containerKey);
	if (!serversProp || tokens[serversProp.valStart]?.value !== '{') {
		return { text: existingText, changed: false };
	}
	const srvOpen = serversProp.valStart;
	const srvClose = serversProp.valEnd;
	const props = listObjectProperties(tokens, srvOpen, srvClose);
	if (!props) {
		return { text: existingText, changed: false };
	}
	const idx = props.findIndex(prop => prop.key === serverKey);
	if (idx < 0) {
		return { text: existingText, changed: false };
	}
	const target = props[idx];
	const rawEnd = target.commaIdx !== undefined ? tokens[target.commaIdx].end : tokens[target.valEnd].end;
	if (props.length === 1) {
		let spanStart = tokens[target.keyIdx].start;
		while (spanStart > tokens[srvOpen].end && (existingText[spanStart - 1] === ' ' || existingText[spanStart - 1] === '\t')) {
			spanStart--;
		}
		if (spanStart > tokens[srvOpen].end && existingText[spanStart - 1] === '\n') {
			spanStart--;
			if (spanStart > tokens[srvOpen].end && existingText[spanStart - 1] === '\r') { spanStart--; }
		}
		const remainingInner = `${existingText.slice(tokens[srvOpen].end, spanStart)}${existingText.slice(rawEnd, tokens[srvClose].start)}`;
		const nextInner = remainingInner.trim().length === 0 ? '' : remainingInner;
		return {
			text: `${existingText.slice(0, tokens[srvOpen].end)}${nextInner}${existingText.slice(tokens[srvClose].start)}`,
			changed: true,
		};
	}
	if (idx < props.length - 1) {
		let spanEnd = rawEnd;
		let cursor = rawEnd;
		while (cursor < tokens[srvClose].start && (existingText[cursor] === ' ' || existingText[cursor] === '\t')) {
			cursor++;
		}
		let spanStart = tokens[target.keyIdx].start;
		if (existingText[cursor] === '\r' && existingText[cursor + 1] === '\n') {
			spanEnd = cursor + 2;
			while (spanStart > tokens[srvOpen].end && (existingText[spanStart - 1] === ' ' || existingText[spanStart - 1] === '\t')) {
				spanStart--;
			}
		} else if (existingText[cursor] === '\n') {
			spanEnd = cursor + 1;
			while (spanStart > tokens[srvOpen].end && (existingText[spanStart - 1] === ' ' || existingText[spanStart - 1] === '\t')) {
				spanStart--;
			}
		} else {
			spanEnd = cursor;
		}
		return {
			text: `${existingText.slice(0, spanStart)}${existingText.slice(spanEnd)}`,
			changed: true,
		};
	}
	const prev = props[idx - 1];
	if (prev.commaIdx === undefined) {
		return { text: existingText, changed: false };
	}
	const commaTok = tokens[prev.commaIdx];
	let spanStart = tokens[target.keyIdx].start;
	while (spanStart > commaTok.end && (existingText[spanStart - 1] === ' ' || existingText[spanStart - 1] === '\t')) {
		spanStart--;
	}
	if (spanStart > commaTok.end && existingText[spanStart - 1] === '\n') {
		spanStart--;
		if (spanStart > commaTok.end && existingText[spanStart - 1] === '\r') { spanStart--; }
	}
	return {
		text: `${existingText.slice(0, commaTok.start)}${existingText.slice(commaTok.end, spanStart)}${existingText.slice(rawEnd)}`,
		changed: true,
	};
}

/** Merges the `tsuzuri` stdio server definition into an existing `.vscode/mcp.json` (JSON or JSONC), preserving comments and other server entries. */
export function mergeVscodeMcpJson(existingText: string | undefined, config: McpServerConfig): string {
	const entry: Record<string, unknown> = {
		type: 'stdio',
		command: config.command,
		args: config.args,
		...(Object.keys(config.env).length ? { env: config.env } : {}),
	};
	return mergeJsoncServerEntry(existingText, 'servers', 'tsuzuri', entry, '.vscode/mcp.json');
}

/** Merges the `tsuzuri` stdio server definition into Claude Code's `~/.claude.json`. */
export function mergeClaudeMcpJson(existingText: string | undefined, config: McpServerConfig): string {
	const entry: Record<string, unknown> = {
		type: 'stdio',
		command: config.command,
		args: config.args,
		...(Object.keys(config.env).length ? { env: config.env } : {}),
	};
	return mergeJsoncServerEntry(existingText, 'mcpServers', 'tsuzuri', entry, '.claude.json');
}

export function removeClaudeMcpJson(existingText: string): { text: string; changed: boolean } {
	return removeJsoncServerEntry(existingText, 'mcpServers', 'tsuzuri', '.claude.json');
}

/** Merges the `tsuzuri` local server definition into GitHub Copilot CLI's `mcp-config.json`. */
export function mergeCopilotCliMcpJson(existingText: string | undefined, config: McpServerConfig): string {
	const entry: Record<string, unknown> = {
		type: 'local',
		command: config.command,
		args: config.args,
		tools: ['*'],
		...(Object.keys(config.env).length ? { env: config.env } : {}),
	};
	return mergeJsoncServerEntry(existingText, 'mcpServers', 'tsuzuri', entry, 'mcp-config.json');
}

export function removeCopilotCliMcpJson(existingText: string): { text: string; changed: boolean } {
	return removeJsoncServerEntry(existingText, 'mcpServers', 'tsuzuri', 'mcp-config.json');
}

/** Merges the `tsuzuri` stdio server definition into Gemini CLI's `settings.json`. */
export function mergeGeminiCliSettingsJson(existingText: string | undefined, config: McpServerConfig): string {
	const entry: Record<string, unknown> = {
		command: config.command,
		args: config.args,
		...(Object.keys(config.env).length ? { env: config.env } : {}),
	};
	return mergeJsoncServerEntry(existingText, 'mcpServers', 'tsuzuri', entry, 'settings.json');
}

export function removeGeminiCliSettingsJson(existingText: string): { text: string; changed: boolean } {
	return removeJsoncServerEntry(existingText, 'mcpServers', 'tsuzuri', 'settings.json');
}

interface TomlSection {
	start: number;
	end: number;
	isArray: boolean;
	keys: string[];
}

function escapeTomlBasicString(value: string): string {
	let out = '"';
	for (let i = 0; i < value.length; i++) {
		const ch = value[i];
		const code = value.charCodeAt(i);
		if (ch === '\\') { out += '\\\\'; }
		else if (ch === '"') { out += '\\"'; }
		else if (ch === '\b') { out += '\\b'; }
		else if (ch === '\t') { out += '\\t'; }
		else if (ch === '\n') { out += '\\n'; }
		else if (ch === '\f') { out += '\\f'; }
		else if (ch === '\r') { out += '\\r'; }
		else if (code < 0x20 || code === 0x7f) { out += `\\u${code.toString(16).padStart(4, '0')}`; }
		else { out += ch; }
	}
	return `${out}"`;
}

function formatTomlKey(key: string): string {
	return /^[A-Za-z0-9_-]+$/.test(key) ? key : escapeTomlBasicString(key);
}

function formatCodexTsuzuriSection(config: McpServerConfig): string {
	const lines = [
		'[mcp_servers.tsuzuri]',
		`command = ${escapeTomlBasicString(config.command)}`,
		`args = [${config.args.map(escapeTomlBasicString).join(', ')}]`,
	];
	const envEntries = Object.entries(config.env);
	if (envEntries.length > 0) {
		const inline = envEntries.map(([key, val]) => `${formatTomlKey(key)} = ${escapeTomlBasicString(val)}`).join(', ');
		lines.push(`env = { ${inline} }`);
	}
	return lines.join('\n');
}

function parseTomlQuotedKey(text: string, start: number): { value: string; next: number } | undefined {
	const quote = text[start];
	if (quote === "'") {
		let i = start + 1;
		while (i < text.length && text[i] !== "'" && text[i] !== '\n' && text[i] !== '\r') { i++; }
		if (text[i] !== "'") { return undefined; }
		return { value: text.slice(start + 1, i), next: i + 1 };
	}
	if (quote === '"') {
		let i = start + 1;
		let out = '';
		while (i < text.length && text[i] !== '\n' && text[i] !== '\r') {
			const ch = text[i];
			if (ch === '"') { return { value: out, next: i + 1 }; }
			if (ch === '\\') {
				const esc = text[i + 1];
				if (esc === undefined || esc === '\n' || esc === '\r') { return undefined; }
				if (esc === '"' || esc === '\\') { out += esc; i += 2; continue; }
				if (esc === 't') { out += '\t'; i += 2; continue; }
				if (esc === 'n') { out += '\n'; i += 2; continue; }
				if (esc === 'r') { out += '\r'; i += 2; continue; }
				if (esc === 'b') { out += '\b'; i += 2; continue; }
				if (esc === 'f') { out += '\f'; i += 2; continue; }
				if (esc === 'u' && /^[0-9a-fA-F]{4}$/.test(text.slice(i + 2, i + 6))) {
					out += String.fromCodePoint(Number.parseInt(text.slice(i + 2, i + 6), 16));
					i += 6;
					continue;
				}
				if (esc === 'U' && /^[0-9a-fA-F]{8}$/.test(text.slice(i + 2, i + 10))) {
					out += String.fromCodePoint(Number.parseInt(text.slice(i + 2, i + 10), 16));
					i += 10;
					continue;
				}
				return undefined;
			}
			out += ch;
			i++;
		}
	}
	return undefined;
}

function parseTomlHeaderLine(text: string, openIdx: number): { isArray: boolean; keys: string[]; lineEnd: number } | undefined {
	const isArray = text[openIdx + 1] === '[';
	let i = openIdx + (isArray ? 2 : 1);
	const keys: string[] = [];
	for (;;) {
		while (i < text.length && (text[i] === ' ' || text[i] === '\t')) { i++; }
		if (text[i] === '"' || text[i] === "'") {
			const parsed = parseTomlQuotedKey(text, i);
			if (!parsed) { return undefined; }
			keys.push(parsed.value);
			i = parsed.next;
		} else {
			const segStart = i;
			while (i < text.length && /[A-Za-z0-9_-]/.test(text[i])) { i++; }
			if (i === segStart) { return undefined; }
			keys.push(text.slice(segStart, i));
		}
		while (i < text.length && (text[i] === ' ' || text[i] === '\t')) { i++; }
		if (text[i] === '.') {
			i++;
			continue;
		}
		break;
	}
	if (keys.length === 0) { return undefined; }
	if (isArray) {
		if (text[i] !== ']' || text[i + 1] !== ']') { return undefined; }
		i += 2;
	} else {
		if (text[i] !== ']') { return undefined; }
		i += 1;
	}
	while (i < text.length && (text[i] === ' ' || text[i] === '\t')) { i++; }
	if (i < text.length && text[i] === '#') {
		while (i < text.length && text[i] !== '\n') { i++; }
	} else if (i < text.length && text[i] !== '\r' && text[i] !== '\n') {
		return undefined;
	}
	if (text[i] === '\r' && text[i + 1] === '\n') { i += 2; }
	else if (text[i] === '\n') { i += 1; }
	return { isArray, keys, lineEnd: i };
}

function scanTomlSections(text: string): TomlSection[] {
	const raw: { start: number; isArray: boolean; keys: string[] }[] = [];
	let i = 0;
	let atLineStart = true;
	let lineStart = 0;
	while (i < text.length) {
		const ch = text[i];
		if (ch === '\n') {
			i++;
			atLineStart = true;
			lineStart = i;
			continue;
		}
		if (ch === '\r') {
			i++;
			continue;
		}
		if (atLineStart && (ch === ' ' || ch === '\t')) {
			i++;
			continue;
		}
		if (atLineStart && ch === '[') {
			const header = parseTomlHeaderLine(text, i);
			if (!header) {
				throw new Error('Existing config.toml contains a malformed TOML table header.');
			}
			raw.push({ start: lineStart, isArray: header.isArray, keys: header.keys });
			i = header.lineEnd;
			atLineStart = true;
			lineStart = i;
			continue;
		}
		atLineStart = false;
		if (ch === '#') {
			while (i < text.length && text[i] !== '\n') { i++; }
			continue;
		}
		if (text.startsWith('"""', i)) {
			i += 3;
			let closed = false;
			while (i < text.length) {
				if (text[i] === '\\') { i += 2; continue; }
				if (text.startsWith('"""', i)) {
					i += 3;
					while (text[i] === '"') { i++; }
					closed = true;
					break;
				}
				i++;
			}
			if (!closed) { throw new Error('Existing config.toml contains an unclosed multiline TOML string.'); }
			continue;
		}
		if (text.startsWith("'''", i)) {
			const close = text.indexOf("'''", i + 3);
			if (close < 0) { throw new Error('Existing config.toml contains an unclosed multiline TOML literal string.'); }
			i = close + 3;
			while (text[i] === "'") { i++; }
			continue;
		}
		if (ch === '"') {
			i++;
			let closed = false;
			while (i < text.length && text[i] !== '\n' && text[i] !== '\r') {
				if (text[i] === '\\') { i += 2; continue; }
				if (text[i] === '"') { i++; closed = true; break; }
				i++;
			}
			if (!closed) { throw new Error('Existing config.toml contains an unclosed TOML string.'); }
			continue;
		}
		if (ch === "'") {
			i++;
			let closed = false;
			while (i < text.length && text[i] !== '\n' && text[i] !== '\r') {
				if (text[i] === "'") { i++; closed = true; break; }
				i++;
			}
			if (!closed) { throw new Error('Existing config.toml contains an unclosed TOML literal string.'); }
			continue;
		}
		i++;
	}
	return raw.map((item, idx) => ({
		start: item.start,
		end: idx + 1 < raw.length ? raw[idx + 1].start : text.length,
		isArray: item.isArray,
		keys: item.keys,
	}));
}

function isCodexTsuzuriSection(section: TomlSection): boolean {
	return !section.isArray && section.keys.length >= 2 && section.keys[0] === 'mcp_servers' && section.keys[1] === 'tsuzuri';
}

/** Merges `[mcp_servers.tsuzuri]` into Codex CLI's `config.toml`, deduplicating any `[mcp_servers.tsuzuri.*]` subtables. */
export function mergeCodexConfigToml(existingText: string | undefined, config: McpServerConfig): string {
	const block = formatCodexTsuzuriSection(config);
	if (!existingText || existingText.trim().length === 0) {
		return `${block}\n`;
	}
	const normalized = existingText.replace(/\r\n/g, '\n');
	const sections = scanTomlSections(normalized);
	const matching = sections.filter(isCodexTsuzuriSection);
	if (matching.length === 0) {
		const trimmedEnd = normalized.replace(/\s+$/, '');
		return `${trimmedEnd}\n\n${block}\n`;
	}
	let out = normalized.slice(0, sections[0].start);
	let inserted = false;
	for (let idx = 0; idx < sections.length; idx++) {
		const sec = sections[idx];
		if (isCodexTsuzuriSection(sec)) {
			if (!inserted) {
				const hasLaterKept = sections.slice(idx + 1).some(later => !isCodexTsuzuriSection(later));
				out += hasLaterKept ? `${block}\n\n` : `${block}\n`;
				inserted = true;
			}
			continue;
		}
		out += normalized.slice(sec.start, sec.end);
	}
	return out;
}

export function removeCodexConfigToml(existingText: string): { text: string; changed: boolean } {
	if (existingText.trim().length === 0) {
		return { text: existingText, changed: false };
	}
	const normalized = existingText.replace(/\r\n/g, '\n');
	const sections = scanTomlSections(normalized);
	if (!sections.some(isCodexTsuzuriSection)) {
		return { text: existingText, changed: false };
	}
	let out = normalized.slice(0, sections[0].start);
	for (const sec of sections) {
		if (isCodexTsuzuriSection(sec)) { continue; }
		out += normalized.slice(sec.start, sec.end);
	}
	const cleaned = out.trim().length === 0 ? '' : `${out.replace(/\n{3,}/g, '\n\n').replace(/\s+$/, '')}\n`;
	return { text: cleaned, changed: true };
}

const SHELL_MARKER_START = '# >>> tsuzuri initialize >>>';
const SHELL_MARKER_END = '# <<< tsuzuri initialize <<<';

function escapeShellDoubleQuoted(value: string): string {
	if (/[\r\n\0]/.test(value)) {
		throw new Error('Directory path for shell PATH setup must not contain control characters.');
	}
	return value.replace(/[\\"$`]/g, '\\$&');
}

function upsertMarkedShellBlock(existingText: string | undefined, block: string): string {
	const normalized = (existingText ?? '').replace(/\r\n/g, '\n');
	const startIdx = normalized.indexOf(SHELL_MARKER_START);
	const endIdx = startIdx >= 0 ? normalized.indexOf(SHELL_MARKER_END, startIdx) : -1;
	if (startIdx >= 0 && endIdx >= 0) {
		let afterEnd = endIdx + SHELL_MARKER_END.length;
		if (normalized[afterEnd] === '\n') { afterEnd++; }
		return `${normalized.slice(0, startIdx)}${block}\n${normalized.slice(afterEnd)}`;
	}
	if (normalized.trim().length === 0) {
		return `${block}\n`;
	}
	const sep = normalized.endsWith('\n\n') ? '' : (normalized.endsWith('\n') ? '\n' : '\n\n');
	return `${normalized}${sep}${block}\n`;
}

function removeMarkedShellBlock(existingText: string): { text: string; changed: boolean } {
	const normalized = existingText.replace(/\r\n/g, '\n');
	const startIdx = normalized.indexOf(SHELL_MARKER_START);
	const endIdx = startIdx >= 0 ? normalized.indexOf(SHELL_MARKER_END, startIdx) : -1;
	if (startIdx < 0 || endIdx < 0) {
		return { text: existingText, changed: false };
	}
	let cutStart = startIdx;
	if (cutStart > 0 && normalized[cutStart - 1] === '\n' && cutStart >= 2 && normalized[cutStart - 2] === '\n') {
		cutStart--;
	}
	let cutEnd = endIdx + SHELL_MARKER_END.length;
	if (normalized[cutEnd] === '\n') { cutEnd++; }
	const combined = `${normalized.slice(0, cutStart)}${normalized.slice(cutEnd)}`;
	return { text: combined, changed: true };
}

export function upsertPosixPathBlock(existingText: string | undefined, shimDir: string): string {
	const quoted = escapeShellDoubleQuoted(shimDir);
	const block = [
		SHELL_MARKER_START,
		'case ":${PATH}:" in',
		`  *:"${quoted}":*) ;;`,
		`  *) export PATH="${quoted}:\${PATH}" ;;`,
		'esac',
		SHELL_MARKER_END,
	].join('\n');
	return upsertMarkedShellBlock(existingText, block);
}

export function removePosixPathBlock(existingText: string): { text: string; changed: boolean } {
	return removeMarkedShellBlock(existingText);
}

export function upsertFishPathBlock(existingText: string | undefined, shimDir: string): string {
	const quoted = escapeShellDoubleQuoted(shimDir);
	const block = [
		SHELL_MARKER_START,
		`fish_add_path --prepend --path "${quoted}"`,
		SHELL_MARKER_END,
	].join('\n');
	return upsertMarkedShellBlock(existingText, block);
}

export function removeFishPathBlock(existingText: string): { text: string; changed: boolean } {
	return removeMarkedShellBlock(existingText);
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

export interface AiEnvironment {
	platform?: NodeJS.Platform;
	homedir?: string;
	env?: NodeJS.ProcessEnv;
	updateWindowsUserPath?: (shimDir: string, action: 'add' | 'remove') => Promise<boolean>;
}

export interface TerminalShimInfo {
	shimDir: string;
	mcpCommand: string;
}

export interface CliAiTarget {
	id: 'claude' | 'copilot' | 'gemini' | 'codex';
	label: string;
	filePath: string;
}

export function resolveCliAiTargets(homedir: string, env: NodeJS.ProcessEnv = process.env): CliAiTarget[] {
	return [
		{
			id: 'claude',
			label: 'Claude Code',
			filePath: env.CLAUDE_CONFIG_DIR ? path.join(env.CLAUDE_CONFIG_DIR, '.claude.json') : path.join(homedir, '.claude.json'),
		},
		{
			id: 'copilot',
			label: 'GitHub Copilot CLI',
			filePath: path.join(env.COPILOT_HOME || path.join(homedir, '.copilot'), 'mcp-config.json'),
		},
		{
			id: 'gemini',
			label: 'Gemini CLI',
			filePath: path.join(env.GEMINI_CLI_HOME ? path.join(env.GEMINI_CLI_HOME, '.gemini') : path.join(homedir, '.gemini'), 'settings.json'),
		},
		{
			id: 'codex',
			label: 'Codex CLI',
			filePath: path.join(env.CODEX_HOME || path.join(homedir, '.codex'), 'config.toml'),
		},
	];
}

async function writeAtomicFile(targetFile: string, content: string, defaultMode: number): Promise<void> {
	let actualTarget = targetFile;
	let mode = defaultMode;
	try {
		const targetStat = await lstat(targetFile);
		if (targetStat.isSymbolicLink()) {
			actualTarget = await realpath(targetFile);
			const resolvedStat = await lstat(actualTarget);
			if (!resolvedStat.isFile()) {
				throw new Error(`Refusing to overwrite non-file '${actualTarget}'.`);
			}
			mode = resolvedStat.mode & 0o777;
		} else if (targetStat.isFile()) {
			mode = targetStat.mode & 0o777;
		} else {
			throw new Error(`Refusing to overwrite non-file '${targetFile}'.`);
		}
	} catch (error) {
		if ((error as NodeJS.ErrnoException)?.code !== 'ENOENT') { throw error; }
	}
	const parent = path.dirname(actualTarget);
	await mkdir(parent, { recursive: true, mode: 0o700 });
	const resolvedParent = await realpath(parent);
	const tmpPath = path.join(resolvedParent, `.${path.basename(actualTarget)}.tmp-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`);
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
	try {
		await rename(tmpPath, actualTarget);
	} catch (error) {
		await unlink(tmpPath).catch(() => undefined);
		throw error;
	}
}

async function readOptionalUserFile(targetFile: string): Promise<string | undefined> {
	try {
		const actual = (await lstat(targetFile)).isSymbolicLink() ? await realpath(targetFile) : targetFile;
		const info = await lstat(actual);
		if (!info.isFile()) {
			throw new Error(`Expected regular file at '${targetFile}'.`);
		}
		return await readFile(actual, 'utf8');
	} catch (error) {
		if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') { return undefined; }
		throw error;
	}
}

/**
 * Ensures `<globalStoragePath>/bin` exposes only `tsuzuri` (avoiding bundled `clang`/`lld` leaking onto shell `PATH`)
 * and returns the stable directory and MCP executable command.
 */
export async function ensureTerminalShims(
	globalStoragePath: string,
	compilerPath: string,
	platform: NodeJS.Platform = process.platform,
): Promise<TerminalShimInfo> {
	await mkdir(globalStoragePath, { recursive: true });
	const shimDir = path.join(globalStoragePath, 'bin');
	await mkdir(shimDir, { recursive: true });
	const dirInfo = await lstat(shimDir);
	if (dirInfo.isSymbolicLink() || !dirInfo.isDirectory()) {
		throw new Error(`Refusing to use symbolic link or non-directory shim path '${shimDir}'.`);
	}
	if (platform === 'win32') {
		const cmdPath = path.join(shimDir, 'tsuzuri.cmd');
		const shPath = path.join(shimDir, 'tsuzuri');
		const cmdContent = `@"${compilerPath.replace(/%/g, '%%')}" %*\r\n@exit /b %ERRORLEVEL%\r\n`;
		const shContent = `#!/bin/sh\nexec '${compilerPath.replace(/\\/g, '/').replace(/'/g, `'\\''`)}' "$@"\n`;
		const [existingCmd, existingSh] = await Promise.all([
			readFile(cmdPath, 'utf8').catch(() => undefined),
			readFile(shPath, 'utf8').catch(() => undefined),
		]);
		if (existingCmd !== cmdContent) {
			await writeFileNoFollow(globalStoragePath, cmdPath, cmdContent);
		}
		if (existingSh !== shContent) {
			await writeFileNoFollow(globalStoragePath, shPath, shContent);
		}
		return { shimDir, mcpCommand: compilerPath };
	}
	const linkPath = path.join(shimDir, 'tsuzuri');
	const currentTarget = await readlink(linkPath).catch(() => undefined);
	if (currentTarget !== compilerPath) {
		const tmpLink = path.join(shimDir, `.tsuzuri.tmp-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`);
		await symlink(compilerPath, tmpLink);
		try {
			await rename(tmpLink, linkPath);
		} catch (error) {
			await unlink(tmpLink).catch(() => undefined);
			throw error;
		}
	}
	return { shimDir, mcpCommand: linkPath };
}

export async function removeTerminalShims(globalStoragePath: string): Promise<void> {
	const shimDir = path.join(globalStoragePath, 'bin');
	for (const name of ['tsuzuri', 'tsuzuri.cmd']) {
		await unlink(path.join(shimDir, name)).catch((error: NodeJS.ErrnoException) => {
			if (error?.code !== 'ENOENT') { throw error; }
		});
	}
}

async function defaultUpdateWindowsUserPath(shimDir: string, action: 'add' | 'remove'): Promise<boolean> {
	const script = [
		'$ErrorActionPreference = "Stop"',
		'$target = $env:TSUZURI_SHIM_DIR',
		'$norm = $target.Trim().TrimEnd("\\")',
		'$action = $env:TSUZURI_PATH_ACTION',
		'$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)',
		'if ($null -eq $key) { $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment") }',
		'$changed = $false',
		'try {',
		'  $raw = $key.GetValue("Path", $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)',
		'  $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString',
		'  if ($null -ne $raw) { $kind = $key.GetValueKind("Path") } else { $raw = "" }',
		'  $parts = @($raw -split ";" | Where-Object { $_ -ne "" })',
		'  if ($action -eq "add") {',
		'    $found = $false',
		'    foreach ($p in $parts) { if ($p.Trim().TrimEnd("\\") -ieq $norm) { $found = $true; break } }',
		'    if (-not $found) {',
		'      $next = if ($parts.Count -gt 0) { (@($target) + $parts) -join ";" } else { $target }',
		'      $key.SetValue("Path", $next, $kind)',
		'      $changed = $true',
		'    }',
		'  } else {',
		'    $kept = @($parts | Where-Object { $_.Trim().TrimEnd("\\") -ine $norm })',
		'    if ($kept.Count -ne $parts.Count) {',
		'      $key.SetValue("Path", ($kept -join ";"), $kind)',
		'      $changed = $true',
		'    }',
		'  }',
		'} finally { $key.Close() }',
		'if ($changed) {',
		'  try {',
		'    Add-Type -Namespace TsuzuriWin32 -Name Native -MemberDefinition \'[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);\'',
		'    $res = [UIntPtr]::Zero',
		'    [void][TsuzuriWin32.Native]::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, "Environment", 0x0002, 5000, [ref]$res)',
		'  } catch {}',
		'  Write-Output "CHANGED"',
		'} else { Write-Output "UNCHANGED" }',
	].join('; ');
	const result = await runProcess('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', script], {
		cwd: os.tmpdir(),
		env: { ...process.env, TSUZURI_SHIM_DIR: shimDir, TSUZURI_PATH_ACTION: action },
		timeout: 30000,
	});
	if (result.code !== 0) {
		throw new Error((result.stderr || result.stdout).trim() || 'Failed to update Windows user PATH.');
	}
	return result.stdout.trim().endsWith('CHANGED');
}

async function resolveUnixShellTargets(homedir: string, shellEnv: string | undefined, platform: NodeJS.Platform): Promise<{ posixFiles: string[]; fishFile?: string }> {
	const shellName = path.basename(shellEnv || '');
	const candidates = ['.zshrc', '.bashrc', '.bash_profile', '.zprofile', '.profile'];
	const selected = new Set<string>();
	if (shellName === 'zsh' || (platform === 'darwin' && !shellName)) {
		selected.add(path.join(homedir, '.zshrc'));
	} else if (shellName === 'bash') {
		selected.add(path.join(homedir, '.bashrc'));
		if (platform === 'darwin') {
			selected.add(path.join(homedir, '.bash_profile'));
		}
	}
	for (const rel of candidates) {
		const full = path.join(homedir, rel);
		if (await exists(full)) {
			selected.add(full);
		}
	}
	let fishFile: string | undefined;
	const fishDir = path.join(homedir, '.config', 'fish');
	if (shellName === 'fish' || await exists(fishDir)) {
		fishFile = path.join(fishDir, 'conf.d', 'tsuzuri.fish');
	}
	if (selected.size === 0 && !fishFile) {
		selected.add(path.join(homedir, '.profile'));
	}
	return { posixFiles: [...selected].sort(), fishFile };
}

export async function configureExternalShellPath(
	shimDir: string,
	options: AiEnvironment = {},
): Promise<string[]> {
	const platform = options.platform ?? process.platform;
	if (platform === 'win32') {
		const updater = options.updateWindowsUserPath ?? defaultUpdateWindowsUserPath;
		const changed = await updater(shimDir, 'add');
		return changed ? ['HKCU\\Environment\\Path'] : [];
	}
	const homedir = options.homedir ?? os.homedir();
	const env = options.env ?? process.env;
	const { posixFiles, fishFile } = await resolveUnixShellTargets(homedir, env.SHELL, platform);
	const updated: string[] = [];
	for (const file of posixFiles) {
		const existing = await readOptionalUserFile(file);
		const next = upsertPosixPathBlock(existing, shimDir);
		if (next !== existing) {
			await writeAtomicFile(file, next, 0o644);
			updated.push(file);
		}
	}
	if (fishFile) {
		const existing = await readOptionalUserFile(fishFile);
		const next = upsertFishPathBlock(existing, shimDir);
		if (next !== existing) {
			await writeAtomicFile(fishFile, next, 0o644);
			updated.push(fishFile);
		}
	}
	return updated;
}

export async function removeExternalShellPath(
	shimDir: string,
	options: AiEnvironment = {},
): Promise<string[]> {
	const platform = options.platform ?? process.platform;
	if (platform === 'win32') {
		const updater = options.updateWindowsUserPath ?? defaultUpdateWindowsUserPath;
		const changed = await updater(shimDir, 'remove');
		return changed ? ['HKCU\\Environment\\Path'] : [];
	}
	const homedir = options.homedir ?? os.homedir();
	const posixCandidates = ['.zshrc', '.zshenv', '.zprofile', '.bashrc', '.bash_profile', '.profile']
		.map(rel => path.join(homedir, rel));
	const updated: string[] = [];
	for (const file of posixCandidates) {
		const existing = await readOptionalUserFile(file);
		if (existing === undefined) { continue; }
		const removed = removePosixPathBlock(existing);
		if (removed.changed) {
			await writeAtomicFile(file, removed.text, 0o644);
			updated.push(file);
		}
	}
	const fishFile = path.join(homedir, '.config', 'fish', 'conf.d', 'tsuzuri.fish');
	const existingFish = await readOptionalUserFile(fishFile);
	if (existingFish !== undefined) {
		const removed = removeFishPathBlock(existingFish);
		if (removed.changed) {
			if (removed.text.trim().length === 0) {
				await unlink(fishFile).catch((error: NodeJS.ErrnoException) => {
					if (error?.code !== 'ENOENT') { throw error; }
				});
			} else {
				await writeAtomicFile(fishFile, removed.text, 0o644);
			}
			updated.push(fishFile);
		}
	}
	return updated;
}

export async function configureCliAiConfigs(
	config: McpServerConfig,
	options: AiEnvironment = {},
): Promise<string[]> {
	const homedir = options.homedir ?? os.homedir();
	const env = options.env ?? process.env;
	const targets = resolveCliAiTargets(homedir, env);
	const planned: { target: CliAiTarget; existing: string | undefined; next: string }[] = [];
	for (const target of targets) {
		const existing = await readOptionalUserFile(target.filePath);
		let next: string;
		try {
			switch (target.id) {
				case 'claude': next = mergeClaudeMcpJson(existing, config); break;
				case 'copilot': next = mergeCopilotCliMcpJson(existing, config); break;
				case 'gemini': next = mergeGeminiCliSettingsJson(existing, config); break;
				case 'codex': next = mergeCodexConfigToml(existing, config); break;
			}
		} catch (error) {
			throw new Error(`Failed to update ${target.label} (${target.filePath}): ${error instanceof Error ? error.message : String(error)}`);
		}
		planned.push({ target, existing, next });
	}
	const updated: string[] = [];
	for (const item of planned) {
		if (item.next !== item.existing) {
			await writeAtomicFile(item.target.filePath, item.next, 0o600);
			updated.push(item.target.filePath);
		}
	}
	return updated;
}

export async function removeCliAiConfigs(options: AiEnvironment = {}): Promise<string[]> {
	const homedir = options.homedir ?? os.homedir();
	const env = options.env ?? process.env;
	const targets = resolveCliAiTargets(homedir, env);
	const planned: { target: CliAiTarget; next: string }[] = [];
	for (const target of targets) {
		const existing = await readOptionalUserFile(target.filePath);
		if (existing === undefined) { continue; }
		let removed: { text: string; changed: boolean };
		try {
			switch (target.id) {
				case 'claude': removed = removeClaudeMcpJson(existing); break;
				case 'copilot': removed = removeCopilotCliMcpJson(existing); break;
				case 'gemini': removed = removeGeminiCliSettingsJson(existing); break;
				case 'codex': removed = removeCodexConfigToml(existing); break;
			}
		} catch (error) {
			throw new Error(`Failed to clean up ${target.label} (${target.filePath}): ${error instanceof Error ? error.message : String(error)}`);
		}
		if (removed.changed) {
			planned.push({ target, next: removed.text });
		}
	}
	const updated: string[] = [];
	for (const item of planned) {
		await writeAtomicFile(item.target.filePath, item.next, 0o600);
		updated.push(item.target.filePath);
	}
	return updated;
}

const TERMINAL_AI_CONFIGURED_KEY = 'tsuzuri.terminalAiConfigured';
const TERMINAL_AI_STAMP_KEY = 'tsuzuri.terminalAiStamp';
const TERMINAL_AI_INTEGRATED_DISABLED_KEY = 'tsuzuri.terminalAiIntegratedDisabled';

function syncIntegratedTerminalEnv(
	context: vscode.ExtensionContext,
	shimDir: string,
	cacheDir: string | undefined,
	platform: NodeJS.Platform,
	env: NodeJS.ProcessEnv,
) {
	const collection = context.environmentVariableCollection;
	if (!collection) { return; }
	collection.description = 'Adds the bundled Tsuzuri CLI and build cache to integrated terminals.';
	const pathKey = platform === 'win32'
		? (Object.keys(env).find(key => key.toLowerCase() === 'path') ?? 'Path')
		: 'PATH';
	for (const candidate of ['PATH', 'Path']) {
		if (candidate !== pathKey) { collection.delete(candidate); }
	}
	const delimiter = platform === 'win32' ? path.win32.delimiter : path.posix.delimiter;
	collection.prepend(pathKey, `${shimDir}${delimiter}`, {
		applyAtProcessCreation: true,
		applyAtShellIntegration: true,
	});
	if (cacheDir) {
		collection.replace('TSUZURI_CACHE_DIR', cacheDir, {
			applyAtProcessCreation: true,
			applyAtShellIntegration: true,
		});
	} else {
		collection.delete('TSUZURI_CACHE_DIR');
	}
}

async function findDirtyOpenDocument(candidates: readonly string[]): Promise<string | undefined> {
	const openDocs = vscode.workspace.textDocuments ?? [];
	const dirtyDocs = openDocs.filter(doc => doc.uri.scheme === 'file' && doc.isDirty);
	if (dirtyDocs.length === 0) { return undefined; }
	for (const candidate of candidates) {
		const resolvedCandidate = path.resolve(candidate);
		const canonicalCandidate = await canonicalize(candidate);
		for (const doc of dirtyDocs) {
			const docResolved = path.resolve(doc.uri.fsPath);
			const docCanonical = await canonicalize(doc.uri.fsPath);
			if (docResolved === resolvedCandidate || docCanonical === canonicalCandidate) {
				return candidate;
			}
		}
	}
	return undefined;
}

export function registerAi(context: vscode.ExtensionContext, output: vscode.OutputChannel, aiEnv: AiEnvironment = {}) {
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

	const platform = aiEnv.platform ?? process.platform;
	const homedir = aiEnv.homedir ?? os.homedir();
	const hostEnv = aiEnv.env ?? process.env;
	let syncQueue: Promise<void> = Promise.resolve();
	const enqueueSync = <T>(fn: () => Promise<T>): Promise<T> => {
		const run = syncQueue.then(fn, fn);
		syncQueue = run.then(() => undefined, () => undefined);
		return run;
	};

	const syncStartupEnvironment = () => enqueueSync(async () => {
		const storagePath = context.globalStorageUri?.fsPath;
		if (!storagePath) { return; }
		const integratedDisabled = context.globalState?.get<boolean>(TERMINAL_AI_INTEGRATED_DISABLED_KEY) === true;
		const cliConfigured = context.globalState?.get<boolean>(TERMINAL_AI_CONFIGURED_KEY) === true;
		if (integratedDisabled && !cliConfigured) { return; }
		const resource = vscode.window.activeTextEditor?.document.uri ?? vscode.workspace.workspaceFolders?.[0]?.uri;
		const tools = await toolchain(context, resource);
		const { shimDir, mcpCommand } = await ensureTerminalShims(storagePath, tools.compiler, platform);
		if (!integratedDisabled) {
			syncIntegratedTerminalEnv(context, shimDir, tools.env.TSUZURI_CACHE_DIR, platform, hostEnv);
		}
		if (cliConfigured) {
			const stamp = `${mcpCommand}\0${tools.env.TSUZURI_CACHE_DIR ?? ''}\0${shimDir}`;
			if (context.globalState?.get<string>(TERMINAL_AI_STAMP_KEY) !== stamp) {
				const globalConfig = buildGlobalMcpServerConfig(mcpCommand, tools.env.TSUZURI_CACHE_DIR);
				const targets = resolveCliAiTargets(homedir, hostEnv);
				let allSucceeded = true;
				for (const target of targets) {
					try {
						const existing = await readOptionalUserFile(target.filePath);
						let next: string;
						switch (target.id) {
							case 'claude': next = mergeClaudeMcpJson(existing, globalConfig); break;
							case 'copilot': next = mergeCopilotCliMcpJson(existing, globalConfig); break;
							case 'gemini': next = mergeGeminiCliSettingsJson(existing, globalConfig); break;
							case 'codex': next = mergeCodexConfigToml(existing, globalConfig); break;
						}
						if (next !== existing) {
							await writeAtomicFile(target.filePath, next, 0o600);
							output.appendLine(`Refreshed ${target.label} MCP configuration: ${target.filePath}`);
						}
					} catch (error) {
						allSucceeded = false;
						output.appendLine(`Tsuzuri CLI MCP auto-refresh skipped for ${target.label} (${target.filePath}): ${String(error)}`);
					}
				}
				if (allSucceeded) {
					await context.globalState?.update(TERMINAL_AI_STAMP_KEY, stamp);
				}
			}
		}
	}).catch(error => {
		output.appendLine(`Tsuzuri terminal environment sync skipped: ${String(error)}`);
	});

	void syncStartupEnvironment();

	context.subscriptions.push(vscode.commands.registerCommand('tsuzuri.configureAi', async (resource?: vscode.Uri) => {
		try {
			const choice = await vscode.window.showQuickPick([
				{
					label: 'Setup Terminal & CLI AI Tools',
					description: 'Configure shell PATH and MCP for Claude Code, GitHub Copilot CLI, Gemini CLI, and Codex CLI',
				},
				{
					label: 'Remove Terminal & CLI AI Tools Setup',
					description: 'Remove Tsuzuri from shell PATH and CLI AI tool configurations',
				},
				{ label: 'Copy MCP Server JSON', description: 'Copy stdio MCP configuration for Claude Code, Cursor, or other clients' },
				{ label: 'Write .vscode/mcp.json', description: 'Add or update the Tsuzuri MCP server in workspace .vscode/mcp.json' },
				{ label: 'Update AGENTS.md and llms.txt', description: 'Refresh AI agent guide files to match the bundled Tsuzuri compiler' },
			], { title: 'Tsuzuri: Configure AI Agents' });
			if (!choice) { return; }
			if (choice.label === 'Setup Terminal & CLI AI Tools') {
				const storagePath = context.globalStorageUri?.fsPath;
				if (!storagePath) {
					throw new Error('VS Code global storage is unavailable in this session.');
				}
				await enqueueSync(async () => {
					const fallbackResource = resource ?? vscode.window.activeTextEditor?.document.uri ?? vscode.workspace.workspaceFolders?.[0]?.uri;
					const tools = await toolchain(context, fallbackResource);
					const cliTargets = resolveCliAiTargets(homedir, hostEnv).map(item => item.filePath);
					const shellTargets = platform === 'win32'
						? []
						: await resolveUnixShellTargets(homedir, hostEnv.SHELL, platform)
							.then(res => [...res.posixFiles, ...(res.fishFile ? [res.fishFile] : [])]);
					const dirtyFile = await findDirtyOpenDocument([...cliTargets, ...shellTargets]);
					if (dirtyFile) {
						void vscode.window.showWarningMessage(`Save your unsaved changes in ${dirtyFile} before running Tsuzuri: Configure AI Agents.`);
						return;
					}
					const { shimDir, mcpCommand } = await ensureTerminalShims(storagePath, tools.compiler, platform);
					syncIntegratedTerminalEnv(context, shimDir, tools.env.TSUZURI_CACHE_DIR, platform, hostEnv);
					const effectiveEnv: AiEnvironment = { ...aiEnv, platform, homedir, env: hostEnv };
					const updatedShells = await configureExternalShellPath(shimDir, effectiveEnv);
					const globalConfig = buildGlobalMcpServerConfig(mcpCommand, tools.env.TSUZURI_CACHE_DIR);
					const updatedClis = await configureCliAiConfigs(globalConfig, effectiveEnv);
					const stamp = `${mcpCommand}\0${tools.env.TSUZURI_CACHE_DIR ?? ''}\0${shimDir}`;
					await context.globalState?.update(TERMINAL_AI_INTEGRATED_DISABLED_KEY, false);
					await context.globalState?.update(TERMINAL_AI_CONFIGURED_KEY, true);
					await context.globalState?.update(TERMINAL_AI_STAMP_KEY, stamp);
					for (const item of [...updatedShells, ...updatedClis]) {
						output.appendLine(`Configured Tsuzuri terminal/CLI integration: ${item}`);
					}
					void vscode.window.showInformationMessage(
						'Configured Tsuzuri PATH and MCP for Claude Code, GitHub Copilot CLI, Gemini CLI, and Codex CLI. Restart open external terminals or CLI sessions to apply.',
					);
				});
				return;
			}
			if (choice.label === 'Remove Terminal & CLI AI Tools Setup') {
				const storagePath = context.globalStorageUri?.fsPath;
				await enqueueSync(async () => {
					const cliTargets = resolveCliAiTargets(homedir, hostEnv).map(item => item.filePath);
					const shellTargets = platform === 'win32'
						? []
						: ['.zshrc', '.zshenv', '.zprofile', '.bashrc', '.bash_profile', '.profile']
							.map(rel => path.join(homedir, rel))
							.concat([path.join(homedir, '.config', 'fish', 'conf.d', 'tsuzuri.fish')]);
					const dirtyFile = await findDirtyOpenDocument([...cliTargets, ...shellTargets]);
					if (dirtyFile) {
						void vscode.window.showWarningMessage(`Save your unsaved changes in ${dirtyFile} before running Tsuzuri: Configure AI Agents.`);
						return;
					}
					const effectiveEnv: AiEnvironment = { ...aiEnv, platform, homedir, env: hostEnv };
					const shimDir = storagePath ? path.join(storagePath, 'bin') : '';
					const removedShells = shimDir ? await removeExternalShellPath(shimDir, effectiveEnv) : [];
					const removedClis = await removeCliAiConfigs(effectiveEnv);
					if (storagePath) {
						await removeTerminalShims(storagePath);
					}
					context.environmentVariableCollection?.clear();
					await context.globalState?.update(TERMINAL_AI_CONFIGURED_KEY, false);
					await context.globalState?.update(TERMINAL_AI_STAMP_KEY, undefined);
					await context.globalState?.update(TERMINAL_AI_INTEGRATED_DISABLED_KEY, true);
					for (const item of [...removedShells, ...removedClis]) {
						output.appendLine(`Removed Tsuzuri terminal/CLI integration: ${item}`);
					}
					void vscode.window.showInformationMessage('Removed Tsuzuri terminal PATH and CLI AI tool configurations.');
				});
				return;
			}
			const root = await projectFor(resource);
			const tools = await toolchain(context, vscode.Uri.file(root));
			const config = buildMcpServerConfig(tools.compiler, root, tools.env.TSUZURI_CACHE_DIR);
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
		sync: () => syncStartupEnvironment(),
		warm: (root: string) => pool.warm(root),
		stop: (root: string) => { pool.stop(root); didChangeServers.fire(); },
		reroot: () => didChangeServers.fire(),
		restart: () => { pool.reset(); didChangeServers.fire(); void syncStartupEnvironment(); },
		dispose: () => pool.dispose(),
	};
}
