import * as assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import * as os from 'node:os';
import * as path from 'node:path';
import { test } from 'node:test';
import { runInThisContext } from 'node:vm';
import * as core from '../core';

function loadAi(vscodeStub: unknown, toolchainStub: unknown, workflowStub: unknown) {
	const file = path.join(__dirname, '..', 'ai.js');
	const run = runInThisContext(`(function (exports, require, module, __filename, __dirname) {${readFileSync(file, 'utf8')}\n})`, { filename: file });
	const mod = { exports: {} as Record<string, any> };
	run(mod.exports, (id: string) => {
		if (id.startsWith('node:')) { return require(id); }
		if (id === 'vscode') { return vscodeStub; }
		if (id === './core') { return core; }
		if (id === './toolchain') { return toolchainStub; }
		if (id === './workflow') { return workflowStub; }
		throw new Error(`ai.js imported unexpected module ${id}`);
	}, mod, file, path.dirname(file));
	return mod.exports;
}

test('buildMcpServerConfig and mergeVscodeMcpJson preserve existing servers cleanly', () => {
	const ai = loadAi({}, {}, {});
	const cfg = ai.buildMcpServerConfig('/opt/tsuzuri/bin/tsuzuri', '/work/app', '/cache/tsuzuri');
	assert.deepEqual(cfg, {
		command: '/opt/tsuzuri/bin/tsuzuri',
		args: ['mcp', '--root', '/work/app'],
		env: { TSUZURI_CACHE_DIR: '/cache/tsuzuri' },
	});
	const fresh = JSON.parse(ai.mergeVscodeMcpJson(undefined, cfg));
	assert.equal(fresh.servers.tsuzuri.type, 'stdio');
	assert.deepEqual(fresh.servers.tsuzuri.args, ['mcp', '--root', '/work/app']);
	const merged = JSON.parse(ai.mergeVscodeMcpJson(JSON.stringify({ inputs: [], servers: { other: { type: 'http', url: 'https://example.invalid' } } }), cfg));
	assert.equal(merged.inputs.length, 0);
	assert.equal(merged.servers.other.url, 'https://example.invalid');
	assert.equal(merged.servers.tsuzuri.command, '/opt/tsuzuri/bin/tsuzuri');
	// JSONC comments and trailing commas are preserved when updating `.vscode/mcp.json`.
	const jsonc = `{
  // User comment
  "servers": {
    /* keep existing */
    "other": { "type": "http", "url": "https://example.invalid" },
  }
}
`;
	const mergedJsonc = ai.mergeVscodeMcpJson(jsonc, cfg);
	assert.match(mergedJsonc, /\/\/ User comment/);
	assert.match(mergedJsonc, /\/\* keep existing \*\//);
	assert.match(mergedJsonc, /"tsuzuri": \{/);
	assert.match(mergedJsonc, /"command": "\/opt\/tsuzuri\/bin\/tsuzuri"/);
});

test('McpSession reuses one resident process across calls and handles cancellation cross-platform', async () => {
	const dir = await mkdtemp(path.join(os.tmpdir(), 'tsuzuri-ai-test-'));
	try {
		const fakeServer = path.join(dir, 'fake-mcp.js');
		await writeFile(fakeServer, `
const readline = require('node:readline');
let calls = 0;
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', line => {
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: '2025-06-18', capabilities: { tools: {} } } }) + '\\n');
  } else if (msg.method === 'tools/call') {
    calls++;
    if (msg.params.name === 'tz_slow') { return; }
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: { content: [{ type: 'text', text: msg.params.name + ':' + calls + ':' + JSON.stringify(msg.params.arguments) }] }
    }) + '\\n');
  }
});
`, 'utf8');
		const ai = loadAi({}, {}, {});
		// Launch `process.execPath` directly with `baseArgs: [fakeServer]` so the test works identically on Windows, macOS, and Linux without a shell.
		const session = new ai.McpSession(process.execPath, dir, process.env, '2026.1229.1', () => undefined, [fakeServer]);
		try {
			const first = await session.callTool('tz_find', { query: 'i64 -> i64' });
			const second = await session.callTool('tz_find', { query: 'string -> i64' });
			assert.equal(first.text, 'tz_find:1:{"query":"i64 -> i64"}');
			assert.equal(second.text, 'tz_find:2:{"query":"string -> i64"}');
			let cancelCb: (() => void) | undefined;
			const token = { isCancellationRequested: false, onCancellationRequested: (cb: () => void) => { cancelCb = cb; return { dispose() {} }; } };
			const slow = session.callTool('tz_slow', {}, token);
			await new Promise(resolve => setTimeout(resolve, 20));
			cancelCb?.();
			await assert.rejects(slow, /Request cancelled/);
		} finally {
			session.dispose();
		}
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});

test('registerAi registers MCP server provider, 9 Language Model Tools, and Configure AI Agents command', async () => {
	const dir = await mkdtemp(path.join(os.tmpdir(), 'tsuzuri-ai-reg-'));
	try {
		await writeFile(path.join(dir, 'Main.tz'), 'def main :: unit -> i32 = \\() -> 0\n', 'utf8');
		const registeredTools = new Map<string, any>();
		let registeredProvider: { id: string; provider: any } | undefined;
		const commands = new Map<string, (...args: unknown[]) => any>();
		const vscodeStub = {
			Uri: { file: (fsPath: string) => ({ fsPath, scheme: 'file' }) },
			Disposable: class { constructor(readonly dispose: () => void) {} },
			EventEmitter: class { event = () => ({ dispose() {} }); fire() {} dispose() {} },
			McpStdioServerDefinition: class {
				cwd: unknown;
				constructor(readonly label: string, readonly command: string, readonly args: string[], readonly env: Record<string, unknown>, readonly version?: string) {}
			},
			LanguageModelToolResult: class { constructor(readonly content: unknown[]) {} },
			LanguageModelTextPart: class { constructor(readonly value: string) {} },
			lm: {
				registerMcpServerDefinitionProvider: (id: string, provider: any) => { registeredProvider = { id, provider }; return { dispose() {} }; },
				registerTool: (name: string, tool: any) => { registeredTools.set(name, tool); return { dispose() {} }; },
			},
			workspace: {
				textDocuments: [{ languageId: 'tsuzuri', uri: { fsPath: path.join(dir, 'Main.tz'), scheme: 'file' } }],
				workspaceFolders: [{ uri: { fsPath: dir, scheme: 'file' } }],
				getConfiguration: () => ({ get: () => undefined }),
				getWorkspaceFolder: () => ({ uri: { fsPath: dir, scheme: 'file' } }),
			},
			window: { activeTextEditor: undefined },
			commands: {
				registerCommand: (name: string, cb: (...args: unknown[]) => any) => { commands.set(name, cb); return { dispose() {} }; },
			},
		};
		const ai = loadAi(
			vscodeStub,
			{ toolchain: async () => ({ compiler: '/mock/tsuzuri', root: '/mock', env: { TSUZURI_CACHE_DIR: '/mock/cache' } }) },
			{
				projectRootFor: async () => ({ root: dir, remaining: false, configured: false }),
				documentHasProject: async () => true,
				projectFor: async () => dir,
				reportError: () => undefined,
			},
		);
		const context = { subscriptions: [] as any[], extension: { packageJSON: { version: '2026.1229.1' } } };
		const handle = ai.registerAi(context, { appendLine: () => undefined });
		try {
			assert.equal(registeredProvider?.id, 'tsuzuri.mcp');
			const defs = await registeredProvider!.provider.provideMcpServerDefinitions();
			assert.equal(defs.length, 1);
			assert.equal(defs[0].label, 'Tsuzuri');
			assert.equal(defs[0].command, '/mock/tsuzuri');
			assert.deepEqual(defs[0].args, ['mcp', '--root', dir]);
			assert.equal(defs[0].env.TSUZURI_CACHE_DIR, '/mock/cache');
			assert.deepEqual([...registeredTools.keys()].sort(), [
				'tsuzuri_brief', 'tsuzuri_callers', 'tsuzuri_check', 'tsuzuri_explain',
				'tsuzuri_find', 'tsuzuri_fix_plan', 'tsuzuri_guide', 'tsuzuri_search', 'tsuzuri_symbol',
			]);
			assert.ok(commands.has('tsuzuri.configureAi'));
			const prepared = registeredTools.get('tsuzuri_find').prepareInvocation({ input: { query: 'i64 -> i64' } });
			assert.match(prepared.invocationMessage, /i64 -> i64/);
			// resolveToolRoot allows opened workspace roots and rejects unopened external roots.
			assert.equal(await ai.resolveToolRoot(dir), dir);
			const outsideAi = loadAi(
				vscodeStub,
				{},
				{
					projectRootFor: async () => ({ root: dir, remaining: false, configured: false }),
					documentHasProject: async () => true,
					projectFor: async (uri?: { fsPath: string }) => uri?.fsPath ?? dir,
					reportError: () => undefined,
				},
			);
			await assert.rejects(
				outsideAi.resolveToolRoot(path.join(os.tmpdir(), 'unopened-secret-project')),
				/not an opened or configured Tsuzuri project/,
			);
		} finally {
			handle.dispose();
		}
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});

test('VS Code languageModelTools schemas match MCP tools.json constraints', () => {
	const pkg = JSON.parse(readFileSync(path.join(__dirname, '..', '..', 'package.json'), 'utf8'));
	const mcpTools = JSON.parse(readFileSync(path.join(__dirname, '..', '..', '..', 'src', 'mcp', 'tools.json'), 'utf8'));
	const byMcpName = new Map<string, any>(mcpTools.map((tool: any) => [tool.name, tool]));
	for (const tool of pkg.contributes.languageModelTools) {
		const mcpName = tool.name.replace(/^tsuzuri_/, 'tz_');
		const mcp = byMcpName.get(mcpName);
		assert.ok(mcp, `missing MCP tool ${mcpName}`);
		assert.deepEqual(tool.inputSchema.required ?? [], mcp.inputSchema.required ?? [], `${tool.name} required`);
		for (const [prop, spec] of Object.entries<any>(tool.inputSchema.properties)) {
			if (prop === 'project') { continue; }
			const mcpSpec = mcp.inputSchema.properties[prop];
			assert.ok(mcpSpec, `${tool.name}.${prop} missing in tools.json`);
			for (const bound of ['minLength', 'maxLength', 'minimum', 'maximum'] as const) {
				assert.equal(spec[bound], mcpSpec[bound], `${tool.name}.${prop}.${bound}`);
			}
		}
	}
});
