/**
 * Setup an agent pastes to connect with a grant. The token is shown once, at
 * creation, so every snippet is built from it here and never refetched.
 * Files an agent may commit read the token from SPACEDRIVE_GRANT_TOKEN.
 */

export const TOKEN_ENV = 'SPACEDRIVE_GRANT_TOKEN';

export interface AgentSetupSnippet {
	id: string;
	label: string;
	/** Where the text goes, in one line. */
	hint: string;
	text: string;
	/** A shell line to run where the agent starts, kept out of `text` so a
	 * copied config never carries the token. */
	shell?: string;
	/** Says where `shell` runs, when that is not the agent's shell. */
	shellHint?: string;
	/** Show `shell` before `text`, for a line that must run first. */
	shellFirst?: boolean;
	/** A caution shown under the snippet. */
	warning?: string;
}

/** Where the mount tab saves the token, readable only by its owner. */
export const MOUNT_TOKEN_FILE = '~/.sd-token';

export interface MountSetup {
	/** The endpoint root `sd mount` takes, from `grants.setup`. */
	url: string;
	token: string;
	/** The folder's name, used for the mount point. */
	name: string;
	writableGrant: boolean;
	loopbackOnly: boolean;
	mountWrites: boolean;
}

/** A directory name for the mount point, safe to paste into a shell. */
function mountDir(name: string): string {
	const safe = name.replace(/[^A-Za-z0-9._-]+/g, '-').replace(/^[-.]+/, '');
	return `~/${safe || 'spacedrive-mount'}`;
}

/**
 * The `sd mount` setup. A mount writes back only when the grant can write,
 * mount writes are on, and the mount runs on this computer against a
 * loopback endpoint. A mount from another machine is always read-only, and
 * an agent there writes with the write tools.
 */
export function mountSnippet(setup: MountSetup): AgentSetupSnippet {
	const dir = mountDir(setup.name);
	let hint: string;
	let warning: string | undefined;
	if (setup.loopbackOnly) {
		warning =
			'The endpoint listens on this computer only, so another machine cannot reach this URL. Mounting elsewhere needs a listener beyond loopback, with TLS.';
		if (!setup.writableGrant) {
			hint = 'Run on this computer. The mount is read-only.';
		} else if (setup.mountWrites) {
			hint =
				'Run on this computer. The mount is read-write: every write goes through the write tools and can be undone.';
		} else {
			hint =
				'Run on this computer. The mount is read-only until mount writes are on: sd config set agent_mcp.mount_writes true.';
		}
	} else {
		hint =
			'Run on the machine that mounts. The mount is read-only, and the endpoint refuses writes that come from another machine.';
	}
	return {
		id: 'mount',
		label: 'Mount',
		hint,
		text: `mkdir -p ${dir}\nsd mount '${setup.url}' --token-file ${MOUNT_TOKEN_FILE} ${dir}`,
		shell: `(umask 077; set -C; rm -f ${MOUNT_TOKEN_FILE}; printf '%s' '${setup.token}' > ${MOUNT_TOKEN_FILE})`,
		shellHint:
			'First, on the same machine, save the token to a file only you can read. Keep this line out of files you commit.',
		shellFirst: true,
		warning
	};
}

/** A pattern as a person reads it: `dir/**` is the folder, `.env*` its
 * files. */
function readablePattern(pattern: string): string {
	const folder = pattern.replace(/\/\*\*$/, '');
	if (folder !== pattern) return folder;
	if (/^[^*?[\]{}]+\*$/.test(pattern)) return `${pattern.slice(0, -1)} files`;
	return pattern;
}

/** The names and patterns no writable grant may touch, as one sentence. */
export function protectedSummary(names: string[], patterns: string[]): string {
	const items = [...names, ...patterns.map(readablePattern)];
	return `Cannot touch ${items.join(', ')}, or patterns set on a space that holds this folder.`;
}

export function agentSetupSnippets(
	url: string,
	token: string
): AgentSetupSnippet[] {
	const exportLine = `export ${TOKEN_ENV}='${token}'`;
	const mcpJson = JSON.stringify(
		{
			mcpServers: {
				spacedrive: {
					type: 'http',
					url,
					headers: {Authorization: `Bearer \${${TOKEN_ENV}}`}
				}
			}
		},
		null,
		2
	);
	const stdio = JSON.stringify(
		{
			mcpServers: {
				spacedrive: {
					command: 'npx',
					args: [
						'-y',
						'mcp-remote',
						url,
						'--header',
						'Authorization:${SPACEDRIVE_AUTH}'
					],
					env: {SPACEDRIVE_AUTH: `Bearer ${token}`}
				}
			}
		},
		null,
		2
	);
	return [
		{
			id: 'claude',
			label: 'Claude Code',
			hint: 'Run in the terminal where the agent works.',
			text: `claude mcp add --transport http spacedrive ${url} --header 'Authorization: Bearer ${token}'`
		},
		{
			id: 'codex',
			label: 'Codex',
			hint: 'Add to ~/.codex/config.toml.',
			text: `[mcp_servers.spacedrive]\nurl = "${url}"\nbearer_token_env_var = "${TOKEN_ENV}"`,
			shell: exportLine
		},
		{
			id: 'json',
			label: '.mcp.json',
			hint: 'A project file. It reads the token from the environment, so the file holds no secret.',
			text: mcpJson,
			shell: exportLine
		},
		{
			id: 'stdio',
			label: 'stdio',
			hint: 'For clients that only start local commands. mcp-remote bridges stdio to the endpoint.',
			text: stdio
		}
	];
}
