import * as assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { lstat, mkdir, mkdtemp, readFile, readlink, rm, symlink, writeFile } from 'node:fs/promises';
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
			assert.equal(spec.type, mcpSpec.type, `${tool.name}.${prop}.type`);
			for (const bound of ['minLength', 'maxLength', 'minimum', 'maximum'] as const) {
				assert.equal(spec[bound], mcpSpec[bound], `${tool.name}.${prop}.${bound}`);
			}
		}
		if (tool.name === 'tsuzuri_check') {
			for (const flag of ['implicit_copy', 'perf', 'stack_escape']) {
				assert.equal(tool.inputSchema.properties[flag]?.type, 'boolean', `tsuzuri_check.${flag}`);
				assert.equal(mcp.inputSchema.properties[flag]?.default, false, `tz_check.${flag}.default`);
			}
		}
	}
});

test('bundled chatInstructions manifest, .vscodeignore, and tsuzuri.instructions.md cover style, FP, borrow, and suffix rules', () => {
	const extRoot = path.join(__dirname, '..', '..');
	const pkg = JSON.parse(readFileSync(path.join(extRoot, 'package.json'), 'utf8'));
	const chatInstructions = pkg.contributes.chatInstructions;
	assert.ok(Array.isArray(chatInstructions) && chatInstructions.length === 1);
	const [entry] = chatInstructions;
	assert.equal(entry.name, 'TsuzuriCodingGuidelines');
	assert.equal(entry.path, './instructions/tsuzuri.instructions.md');
	assert.equal(entry.when, 'config.tsuzuri.chatInstructions');
	const cfgProp = pkg.contributes.configuration.properties['tsuzuri.chatInstructions'];
	assert.equal(cfgProp?.type, 'boolean');
	assert.equal(cfgProp?.default, true);
	const vscodeignore = readFileSync(path.join(extRoot, '.vscodeignore'), 'utf8');
	assert.match(vscodeignore, /^!instructions\/\*\*$/m);
	const packageScript = readFileSync(path.join(extRoot, 'scripts', 'package.mjs'), 'utf8');
	assert.ok(packageScript.includes("'extension/instructions/tsuzuri.instructions.md'"));
	const instructions = readFileSync(path.join(extRoot, entry.path), 'utf8');
	assert.ok(!instructions.includes('\r'), 'tsuzuri.instructions.md must use LF line endings');
	assert.match(instructions, /^---\n[\s\S]*?^applyTo:\s*"\*\*\/\*\.tz,\*\*\/\*\.tt,\*\*\/\*\.tc"$/m);
	for (const required of [
		'#tsuzuriGuide',
		'#tsuzuriCheck',
		'Linux Kernel Coding Style',
		'Functional Programming and Ownership Idioms',
		'Omit call-site `ref` and `ref mut` unless strictly required',
		'Canonical All-Lowercase Short Suffixes Only',
		'Never use full type-name or alias suffixes',
	]) {
		assert.ok(instructions.includes(required), `tsuzuri.instructions.md missing: ${required}`);
	}
	const repoRoot = path.join(extRoot, '..');
	assert.equal(readFileSync(path.join(repoRoot, '.github', 'instructions', 'tsuzuri.instructions.md'), 'utf8'), instructions);
	assert.equal(readFileSync(path.join(repoRoot, '.agents', 'instructions', 'tsuzuri.instructions.md'), 'utf8'), instructions);
	const stripFrontmatter = (md: string) => md.replace(/^---\n[\s\S]*?\n---\n+/, '');
	assert.equal(stripFrontmatter(readFileSync(path.join(repoRoot, '.claude', 'rules', 'tsuzuri.md'), 'utf8')), stripFrontmatter(instructions));
	assert.match(readFileSync(path.join(repoRoot, '.agents', 'rules', 'tsuzuri.md'), 'utf8'), /\.\.\/instructions\/tsuzuri\.instructions\.md/);
});

test('Claude Code, GitHub Copilot CLI, Gemini CLI, and Codex CLI MCP configs merge and remove cleanly', () => {
	const ai = loadAi({}, {}, {});
	const cfg = ai.buildGlobalMcpServerConfig('/storage/bin/tsuzuri', '/storage/cache/abc');
	assert.deepEqual(cfg, {
		command: '/storage/bin/tsuzuri',
		args: ['mcp'],
		env: { TSUZURI_CACHE_DIR: '/storage/cache/abc' },
	});

	// Claude Code (~/.claude.json): preserves top-level user fields, comments, and sibling mcpServers across middle/last removal.
	const claudeMiddle = `{
  "numStartups": 12,
  "mcpServers": {
    "alpha": { "type": "stdio", "command": "alpha" },
    "tsuzuri": { "type": "stdio", "command": "/old/tsuzuri", "args": ["mcp"] }, // inline note
    "omega": { "type": "stdio", "command": "omega" }
  }
}
`;
	const claudeRemovedMiddle = ai.removeClaudeMcpJson(claudeMiddle);
	assert.equal(claudeRemovedMiddle.changed, true);
	assert.match(claudeRemovedMiddle.text, /\/\/ inline note/);
	assert.ok(!claudeRemovedMiddle.text.includes('/old/tsuzuri'));
	const claudeInitial = JSON.stringify({
		numStartups: 12,
		mcpServers: {
			alpha: { type: 'stdio', command: 'alpha' },
			omega: { type: 'stdio', command: 'omega' },
		},
	}, null, 2);
	const claudeMerged = ai.mergeClaudeMcpJson(claudeInitial, cfg);
	const claudeParsed = JSON.parse(claudeMerged);
	assert.equal(claudeParsed.numStartups, 12);
	assert.equal(claudeParsed.mcpServers.alpha.command, 'alpha');
	assert.deepEqual(claudeParsed.mcpServers.tsuzuri, {
		type: 'stdio',
		command: '/storage/bin/tsuzuri',
		args: ['mcp'],
		env: { TSUZURI_CACHE_DIR: '/storage/cache/abc' },
	});
	const claudeRemovedLast = ai.removeClaudeMcpJson(claudeMerged);
	assert.equal(claudeRemovedLast.changed, true);
	assert.deepEqual(JSON.parse(claudeRemovedLast.text).mcpServers, {
		alpha: { type: 'stdio', command: 'alpha' },
		omega: { type: 'stdio', command: 'omega' },
	});

	// GitHub Copilot CLI (~/.copilot/mcp-config.json): includes `type: "local"` and `tools: ["*"]`, plus sole-entry removal.
	const copilotMerged = ai.mergeCopilotCliMcpJson(undefined, cfg);
	assert.deepEqual(JSON.parse(copilotMerged), {
		mcpServers: {
			tsuzuri: {
				type: 'local',
				command: '/storage/bin/tsuzuri',
				args: ['mcp'],
				tools: ['*'],
				env: { TSUZURI_CACHE_DIR: '/storage/cache/abc' },
			},
		},
	});
	const copilotWithLater = JSON.stringify({
		mcpServers: {
			tsuzuri: JSON.parse(copilotMerged).mcpServers.tsuzuri,
			later: { type: 'local', command: 'node', args: ['srv.js'], tools: ['*'] },
		},
	}, null, 2);
	const copilotRemovedFirst = ai.removeCopilotCliMcpJson(copilotWithLater);
	assert.equal(copilotRemovedFirst.changed, true);
	assert.deepEqual(JSON.parse(copilotRemovedFirst.text), {
		mcpServers: {
			later: { type: 'local', command: 'node', args: ['srv.js'], tools: ['*'] },
		},
	});
	const copilotRemovedSole = ai.removeCopilotCliMcpJson(copilotMerged);
	assert.equal(copilotRemovedSole.changed, true);
	assert.deepEqual(JSON.parse(copilotRemovedSole.text), { mcpServers: {} });

	// Gemini CLI (~/.gemini/settings.json): omits `type` and preserves theme/auth settings.
	const geminiMerged = ai.mergeGeminiCliSettingsJson('{"theme":"GitHub"}', cfg);
	assert.deepEqual(JSON.parse(geminiMerged), {
		theme: 'GitHub',
		mcpServers: {
			tsuzuri: {
				command: '/storage/bin/tsuzuri',
				args: ['mcp'],
				env: { TSUZURI_CACHE_DIR: '/storage/cache/abc' },
			},
		},
	});
	const geminiRemoved = ai.removeGeminiCliSettingsJson(geminiMerged);
	assert.equal(geminiRemoved.changed, true);
	assert.deepEqual(JSON.parse(geminiRemoved.text), { theme: 'GitHub', mcpServers: {} });

	// Codex CLI (~/.codex/config.toml): handles Windows backslashes, ignores multiline string content, and deduplicates `[mcp_servers.tsuzuri.env]`.
	const winCfg = ai.buildGlobalMcpServerConfig('C:\\Users\\Alice\\.vscode\\extensions\\tsuzuri\\bin\\tsuzuri.exe', 'C:\\Users\\Alice\\AppData\\Roaming\\cache');
	const existingToml = [
		'model = "gpt-5-codex"',
		'developer_instructions = """',
		'Keep literal example untouched:',
		'[mcp_servers.tsuzuri]',
		'command = "fake"',
		'"""',
		'',
		'[mcp_servers.github]',
		'command = "npx"',
		'args = ["-y", "@modelcontextprotocol/server-github"]',
		'',
		'[mcp_servers.tsuzuri]',
		'command = "/old/tsuzuri"',
		'args = ["mcp"]',
		'',
		'[mcp_servers.tsuzuri.env]',
		'TSUZURI_CACHE_DIR = "/old/cache"',
		'',
		'[projects."/work/demo"]',
		'trust_level = "trusted"',
		'',
	].join('\n');
	const codexUpdated = ai.mergeCodexConfigToml(existingToml, winCfg);
	assert.match(codexUpdated, /command = "fake"/);
	assert.ok(!codexUpdated.includes('[mcp_servers.tsuzuri.env]'), codexUpdated);
	assert.ok(!codexUpdated.includes('/old/tsuzuri'), codexUpdated);
	assert.match(codexUpdated, /command = "C:\\\\Users\\\\Alice\\\\\.vscode\\\\extensions\\\\tsuzuri\\\\bin\\\\tsuzuri\.exe"/);
	assert.match(codexUpdated, /env = \{ TSUZURI_CACHE_DIR = "C:\\\\Users\\\\Alice\\\\AppData\\\\Roaming\\\\cache" \}/);
	assert.match(codexUpdated, /\[mcp_servers\.github\]/);
	assert.match(codexUpdated, /\[projects\."\/work\/demo"\]/);

	const codexRemoved = ai.removeCodexConfigToml(codexUpdated);
	assert.equal(codexRemoved.changed, true);
	assert.match(codexRemoved.text, /command = "fake"/);
	assert.ok(!codexRemoved.text.includes('tsuzuri.exe'), codexRemoved.text);
	assert.match(codexRemoved.text, /\[mcp_servers\.github\]/);
	assert.match(codexRemoved.text, /\[projects\."\/work\/demo"\]/);
});

test('ensureTerminalShims and shell PATH blocks work for Unix symlinks, dotfiles symlinks, and Windows wrappers', async () => {
	const dir = await mkdtemp(path.join(os.tmpdir(), 'tsuzuri-shims-'));
	try {
		const ai = loadAi({}, {}, {});
		const winStorage = path.join(dir, 'win-storage');
		const winCompiler = 'C:\\Program Files\\Tsuzuri %DEV%\\bin\\tsuzuri.exe';
		const winShim = await ai.ensureTerminalShims(winStorage, winCompiler, 'win32');
		assert.equal(winShim.mcpCommand, winCompiler);
		const cmdText = await readFile(path.join(winShim.shimDir, 'tsuzuri.cmd'), 'utf8');
		const shText = await readFile(path.join(winShim.shimDir, 'tsuzuri'), 'utf8');
		assert.match(cmdText, /"C:\\Program Files\\Tsuzuri %%DEV%%\\bin\\tsuzuri\.exe" %\*/);
		assert.match(shText, /exec 'C:\/Program Files\/Tsuzuri %DEV%\/bin\/tsuzuri\.exe' "\$@"/);

		if (process.platform !== 'win32') {
			const unixStorage = path.join(dir, 'unix-storage');
			const fakeCompiler = path.join(dir, 'compiler-v1', 'tsuzuri');
			await mkdir(path.dirname(fakeCompiler), { recursive: true });
			await writeFile(fakeCompiler, '#!/bin/sh\nexit 0\n', { mode: 0o755 });
			const unixShim = await ai.ensureTerminalShims(unixStorage, fakeCompiler, 'darwin');
			assert.equal(unixShim.mcpCommand, path.join(unixShim.shimDir, 'tsuzuri'));
			assert.equal(await readlink(unixShim.mcpCommand), fakeCompiler);

			// Preserves user dotfiles symlinks (e.g. ~/.zshrc -> ~/dotfiles/zshrc) when adding and removing PATH block.
			const home = path.join(dir, 'home');
			const dotfiles = path.join(dir, 'dotfiles');
			await mkdir(path.join(home, '.config', 'fish'), { recursive: true });
			await mkdir(dotfiles, { recursive: true });
			const realZshrc = path.join(dotfiles, 'zshrc');
			await writeFile(realZshrc, 'export EDITOR=vim\n', 'utf8');
			await symlink(realZshrc, path.join(home, '.zshrc'));

			const updatedShells = await ai.configureExternalShellPath(unixShim.shimDir, {
				platform: 'darwin',
				homedir: home,
				env: { SHELL: '/bin/zsh' },
			});
			assert.ok(updatedShells.includes(path.join(home, '.zshrc')));
			assert.ok(updatedShells.includes(path.join(home, '.config', 'fish', 'conf.d', 'tsuzuri.fish')));
			assert.equal((await lstat(path.join(home, '.zshrc'))).isSymbolicLink(), true, 'dotfiles symlink must remain intact');
			const zshContent = await readFile(realZshrc, 'utf8');
			assert.match(zshContent, /export EDITOR=vim/);
			assert.match(zshContent, /# >>> tsuzuri initialize >>>/);
			// Re-running is idempotent and reports zero rewritten files.
			const secondRun = await ai.configureExternalShellPath(unixShim.shimDir, {
				platform: 'darwin',
				homedir: home,
				env: { SHELL: '/bin/zsh' },
			});
			assert.deepEqual(secondRun, []);

			const removedShells = await ai.removeExternalShellPath(unixShim.shimDir, {
				platform: 'darwin',
				homedir: home,
				env: { SHELL: '/bin/zsh' },
			});
			assert.ok(removedShells.includes(path.join(home, '.zshrc')));
			assert.equal(await readFile(realZshrc, 'utf8'), 'export EDITOR=vim\n');
			assert.equal((await lstat(path.join(home, '.zshrc'))).isSymbolicLink(), true);

			// Sourcing the POSIX PATH block twice in `/bin/sh` with spaces in `shimDir` prepends `shimDir` once without duplication.
			const spacedStorage = path.join(dir, 'Storage With Space');
			const spacedShim = await ai.ensureTerminalShims(spacedStorage, fakeCompiler, 'linux');
			const rcScript = path.join(dir, 'rc.sh');
			await writeFile(rcScript, ai.upsertPosixPathBlock(undefined, spacedShim.shimDir), 'utf8');
			const shCheck = await core.runProcess('/bin/sh', ['-c', '. "$1"; . "$1"; printf "%s" "$PATH"', 'sh', rcScript], {
				cwd: dir,
				env: { PATH: '/usr/bin:/bin' },
			});
			assert.equal(shCheck.code, 0, shCheck.stderr);
			assert.equal(shCheck.stdout, `${spacedShim.shimDir}:/usr/bin:/bin`);
		}

		// Malformed existing user CLI config rejects upfront without modifying sibling CLI config files.
		const badHome = path.join(dir, 'bad-home');
		await mkdir(path.join(badHome, '.gemini'), { recursive: true });
		await writeFile(path.join(badHome, '.gemini', 'settings.json'), '{ broken json', 'utf8');
		await assert.rejects(
			ai.configureCliAiConfigs(ai.buildGlobalMcpServerConfig('/bin/tsuzuri', '/cache'), { homedir: badHome, env: {} }),
			/Failed to update Gemini CLI/,
		);
		assert.equal(await core.exists(path.join(badHome, '.claude.json')), false, 'must not partially write other CLI configs on failure');
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});

test('Configure AI Agents one-click setup configures PATH and all 4 CLIs, auto-refreshes on upgrade, and cleans up', async () => {
	const dir = await mkdtemp(path.join(os.tmpdir(), 'tsuzuri-ai-e2e-'));
	try {
		const home = path.join(dir, 'home');
		const storage = path.join(dir, 'global-storage');
		await mkdir(home, { recursive: true });
		let activeCompiler = 'C:\\Users\\Dev\\.vscode\\extensions\\tmidorikawa.tsuzuri-2026.1230.1-win32-x64\\toolchain\\bin\\tsuzuri.exe';
		let activeCache = 'C:\\Users\\Dev\\AppData\\Roaming\\Code\\User\\globalStorage\\tmidorikawa.tsuzuri\\cache\\v1';
		let nextPickLabel = 'Setup Terminal & CLI AI Tools';
		const winPathActions: { shimDir: string; action: 'add' | 'remove' }[] = [];
		const envVars = new Map<string, { op: string; value: string }>();
		const globalStateStore = new Map<string, unknown>();
		const commands = new Map<string, (...args: unknown[]) => Promise<void>>();
		const infoMessages: string[] = [];

		const makeContext = () => ({
			subscriptions: [] as any[],
			extension: { packageJSON: { version: '2026.1230.1' } },
			globalStorageUri: { fsPath: storage },
			globalState: {
				get: <T>(key: string) => globalStateStore.get(key) as T | undefined,
				update: async (key: string, value: unknown) => {
					if (value === undefined) { globalStateStore.delete(key); }
					else { globalStateStore.set(key, value); }
				},
			},
			environmentVariableCollection: {
				description: undefined as string | undefined,
				prepend: (key: string, value: string) => { envVars.set(key, { op: 'prepend', value }); },
				replace: (key: string, value: string) => { envVars.set(key, { op: 'replace', value }); },
				delete: (key: string) => { envVars.delete(key); },
				clear: () => { envVars.clear(); },
			},
		});

		const vscodeStub = {
			Uri: { file: (fsPath: string) => ({ fsPath, scheme: 'file' }) },
			Disposable: class { constructor(readonly dispose: () => void) {} },
			EventEmitter: class { event = () => ({ dispose() {} }); fire() {} dispose() {} },
			workspace: { textDocuments: [], workspaceFolders: undefined },
			window: {
				activeTextEditor: undefined,
				showQuickPick: async (items: { label: string }[]) => items.find(item => item.label === nextPickLabel),
				showInformationMessage: (msg: string) => { infoMessages.push(msg); return Promise.resolve(undefined); },
				showWarningMessage: () => Promise.resolve(undefined),
			},
			commands: {
				registerCommand: (name: string, cb: (...args: unknown[]) => Promise<void>) => { commands.set(name, cb); return { dispose() {} }; },
			},
		};

		const ai = loadAi(
			vscodeStub,
			{ toolchain: async () => ({ compiler: activeCompiler, root: path.dirname(activeCompiler), env: { TSUZURI_CACHE_DIR: activeCache } }) },
			{
				projectRootFor: async () => { throw new Error('No project open'); },
				documentHasProject: async () => false,
				projectFor: async () => { throw new Error('Open a Tsuzuri folder or source file first.'); },
				reportError: (err: unknown) => { throw err; },
			},
		);

		const aiEnv = {
			platform: 'win32' as const,
			homedir: home,
			env: { Path: 'C:\\Windows\\System32' },
			updateWindowsUserPath: async (shimDir: string, action: 'add' | 'remove') => {
				winPathActions.push({ shimDir, action });
				return true;
			},
		};

		// 1. Just activating the extension automatically populates VS Code integrated terminal PATH & TSUZURI_CACHE_DIR without touching home dotfiles.
		const ctx1 = makeContext();
		const handle1 = ai.registerAi(ctx1, { appendLine: () => undefined }, aiEnv);
		await handle1.sync();
		assert.equal(envVars.get('Path')?.op, 'prepend');
		assert.equal(envVars.get('Path')?.value, `${path.join(storage, 'bin')};`);
		assert.equal(envVars.get('TSUZURI_CACHE_DIR')?.value, activeCache);
		assert.equal(winPathActions.length, 0, 'activation alone must not modify external user PATH');

		// 2. Running `Tsuzuri: Configure AI Agents` -> `Setup Terminal & CLI AI Tools` works even with no project open and configures all 4 CLIs + external PATH.
		await commands.get('tsuzuri.configureAi')!();
		assert.equal(winPathActions.length, 1);
		assert.equal(winPathActions[0].action, 'add');
		const claudeJson = JSON.parse(await readFile(path.join(home, '.claude.json'), 'utf8'));
		const copilotJson = JSON.parse(await readFile(path.join(home, '.copilot', 'mcp-config.json'), 'utf8'));
		const geminiJson = JSON.parse(await readFile(path.join(home, '.gemini', 'settings.json'), 'utf8'));
		const codexToml = await readFile(path.join(home, '.codex', 'config.toml'), 'utf8');
		assert.equal(claudeJson.mcpServers.tsuzuri.command, activeCompiler);
		assert.equal(copilotJson.mcpServers.tsuzuri.command, activeCompiler);
		assert.deepEqual(copilotJson.mcpServers.tsuzuri.tools, ['*']);
		assert.equal(geminiJson.mcpServers.tsuzuri.command, activeCompiler);
		assert.ok(codexToml.includes('2026.1230.1'), codexToml);
		handle1.dispose();

		// 3. Simulating an extension version update: next startup automatically refreshes all 4 CLI configs and shims with zero user interaction.
		activeCompiler = 'C:\\Users\\Dev\\.vscode\\extensions\\tmidorikawa.tsuzuri-2026.1231.1-win32-x64\\toolchain\\bin\\tsuzuri.exe';
		activeCache = 'C:\\Users\\Dev\\AppData\\Roaming\\Code\\User\\globalStorage\\tmidorikawa.tsuzuri\\cache\\v2';
		const ctx2 = makeContext();
		const handle2 = ai.registerAi(ctx2, { appendLine: () => undefined }, aiEnv);
		await handle2.sync();
		assert.equal(JSON.parse(await readFile(path.join(home, '.claude.json'), 'utf8')).mcpServers.tsuzuri.command, activeCompiler);
		assert.equal(JSON.parse(await readFile(path.join(home, '.copilot', 'mcp-config.json'), 'utf8')).mcpServers.tsuzuri.env.TSUZURI_CACHE_DIR, activeCache);
		assert.equal(JSON.parse(await readFile(path.join(home, '.gemini', 'settings.json'), 'utf8')).mcpServers.tsuzuri.command, activeCompiler);
		const refreshedToml = await readFile(path.join(home, '.codex', 'config.toml'), 'utf8');
		assert.ok(refreshedToml.includes('2026.1231.1') && !refreshedToml.includes('2026.1230.1'), refreshedToml);
		assert.match(await readFile(path.join(storage, 'bin', 'tsuzuri.cmd'), 'utf8'), /2026\.1231\.1/);

		// 4. Running `Remove Terminal & CLI AI Tools Setup` cleans up external PATH, all 4 CLI MCP entries, shims, and integrated terminal overrides.
		nextPickLabel = 'Remove Terminal & CLI AI Tools Setup';
		await commands.get('tsuzuri.configureAi')!();
		assert.equal(winPathActions.length, 2);
		assert.equal(winPathActions[1].action, 'remove');
		assert.deepEqual(JSON.parse(await readFile(path.join(home, '.claude.json'), 'utf8')).mcpServers, {});
		assert.deepEqual(JSON.parse(await readFile(path.join(home, '.copilot', 'mcp-config.json'), 'utf8')).mcpServers, {});
		assert.deepEqual(JSON.parse(await readFile(path.join(home, '.gemini', 'settings.json'), 'utf8')).mcpServers, {});
		assert.equal(await readFile(path.join(home, '.codex', 'config.toml'), 'utf8'), '');
		assert.equal(envVars.size, 0);
		handle2.dispose();
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});
