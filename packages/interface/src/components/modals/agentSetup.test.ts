import {describe, expect, test} from 'bun:test';
import {mountSnippet, protectedSummary, type MountSetup} from './agentSetup';

const TOKEN = 'sdg_secret_token';

const setup = (overrides: Partial<MountSetup>): MountSetup => ({
	url: 'http://127.0.0.1:7765',
	token: TOKEN,
	name: 'My Site',
	writableGrant: true,
	loopbackOnly: true,
	mountWrites: true,
	...overrides
});

describe('mountSnippet', () => {
	test('mounts the endpoint URL from a token file and keeps the token out of text', () => {
		const snippet = mountSnippet(setup({}));
		expect(snippet.text).toContain(
			"sd mount 'http://127.0.0.1:7765' --token-file ~/.sd-token ~/My-Site"
		);
		expect(snippet.text).not.toContain(TOKEN);
		expect(snippet.text).not.toContain('--token ');
		expect(snippet.shell).toContain(TOKEN);
		expect(snippet.shell).toContain('umask 077');
		// An existing file keeps its mode under umask, so it is replaced.
		expect(snippet.shell).toContain('set -C; rm -f ~/.sd-token;');
	});

	test('quotes an IPv6 URL so the shell does not glob it', () => {
		const snippet = mountSnippet(setup({url: 'http://[::1]:7765'}));
		expect(snippet.text).toContain("sd mount 'http://[::1]:7765' ");
	});

	test('a loopback mount with mount writes on is read-write', () => {
		const snippet = mountSnippet(setup({}));
		expect(snippet.hint).toContain('read-write');
		expect(snippet.warning).toContain('this computer only');
	});

	test('a loopback mount waits for mount writes', () => {
		const snippet = mountSnippet(setup({mountWrites: false}));
		expect(snippet.hint).toContain('read-only');
		expect(snippet.hint).toContain('agent_mcp.mount_writes');
	});

	test('a read-only grant mounts read-only', () => {
		expect(mountSnippet(setup({writableGrant: false})).hint).toContain(
			'read-only'
		);
	});

	test('a mount from another machine is read-only', () => {
		const snippet = mountSnippet(
			setup({loopbackOnly: false, url: 'https://nas.example:7765'})
		);
		expect(snippet.hint).toContain('read-only');
		expect(snippet.hint).not.toContain('read-write');
		expect(snippet.hint).not.toContain('write tools');
		expect(snippet.warning).toBeUndefined();
	});
});

describe('protectedSummary', () => {
	test('lists the names and patterns as a person reads them', () => {
		const text = protectedSummary(
			['.git', 'AGENTS.md'],
			['GEMINI.md', '.github/workflows/**', '.env*']
		);
		expect(text).toBe(
			'Cannot touch .git, AGENTS.md, GEMINI.md, .github/workflows, .env files, or patterns set on a space that holds this folder.'
		);
	});
});
