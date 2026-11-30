/**
 * Platform-agnostic transport layer for Spacedrive client
 * Uses Bun APIs for Unix sockets and Tauri invoke for browser
 */

import { DEFAULT_EVENT_SUBSCRIPTION } from "./event-filter";
import type { SdPath } from "./generated/types";

export interface EventFilter {
	library_id?: string;
	job_id?: string;
	device_id?: string;
	resource_type?: string;
	path_scope?: SdPath;
	include_descendants?: boolean;
}

export interface SubscriptionOptions {
	event_types?: string[];
	filter?: EventFilter;
}

export interface Transport {
	sendRequest(request: any): Promise<any>;
	subscribe(
		callback: (event: any) => void,
		options?: SubscriptionOptions,
	): Promise<() => void>;
}

/**
 * Tauri transport using IPC invoke
 * This works in the browser (Tauri webview)
 */
export class TauriTransport implements Transport {
	private invoke: (cmd: string, args?: any) => Promise<any>;
	private listen: (
		event: string,
		handler: (event: any) => void,
	) => Promise<() => void>;

	constructor(
		invoke: (cmd: string, args?: any) => Promise<any>,
		listen: (
			event: string,
			handler: (event: any) => void,
		) => Promise<() => void>,
	) {
		this.invoke = invoke;
		this.listen = listen;
	}

	async sendRequest(request: any): Promise<any> {
		const response = await this.invoke("daemon_request", { request });
		return response;
	}

	async subscribe(
		callback: (event: any) => void,
		options?: SubscriptionOptions,
	): Promise<() => void> {
		// Each subscription gets its own event name. The daemon filters per
		// subscription, and a shared name would deliver every subscription's
		// events to every listener.
		const channel = `core-event:${crypto.randomUUID()}`;
		const args = {
			channel,
			eventTypes: options?.event_types ?? DEFAULT_EVENT_SUBSCRIPTION,
			filter: options?.filter ?? null,
		};

		// Listen FIRST so buffered events replayed by the daemon are not lost.
		// subscribe_to_events creates a TCP connection that may emit events
		// before the invoke promise resolves.
		const unlisten = await this.listen(channel, (tauriEvent: any) => {
			callback(tauriEvent.payload);
		});

		let subscriptionId: any;
		try {
			subscriptionId = await this.invoke("subscribe_to_events", args);
		} catch (e) {
			unlisten();
			throw e;
		}

		// Return cleanup function that properly unsubscribes
		return async () => {
			unlisten();
			try {
				await this.invoke("unsubscribe_from_events", {
					subscriptionId,
				});
			} catch (e) {
				console.warn("[TauriTransport] Failed to unsubscribe:", e);
			}
		};
	}
}

/**
 * The daemon's RPC secret, or a function that reads the current one from
 * rpc.secret in its data directory.
 */
export type RpcSecret = string | (() => string | Promise<string>);

/**
 * TCP socket transport for Bun/Node environments
 * Connects to daemon via TCP (e.g., "127.0.0.1:6969")
 *
 * The daemon serves a connection only after its first line presents the
 * secret it wrote to rpc.secret in its data directory at start. The daemon
 * issues a new secret every time it starts, so a long-lived client passes a
 * function that reads the file; it is called for every connection.
 */
export class TcpSocketTransport implements Transport {
	/**
	 * @param clientCredential A registered client's `sdc_` credential. With
	 * one, the secret is nested beside it, so a daemon that predates
	 * registered clients refuses the connection instead of ignoring the
	 * credential.
	 */
	constructor(
		private socketAddr: string,
		private secret: RpcSecret,
		private clientCredential?: string,
	) {}

	private async authLine(): Promise<string> {
		const secret = (
			typeof this.secret === "string" ? this.secret : await this.secret()
		).trim();
		const auth = this.clientCredential
			? { secret, client: this.clientCredential }
			: secret;
		return JSON.stringify({ auth }) + "\n";
	}

	async sendRequest(request: any): Promise<any> {
		// Parse socket address (e.g., "127.0.0.1:6969")
		const [hostname, portStr] = this.socketAddr.split(":");
		const port = parseInt(portStr, 10);
		const authLine = await this.authLine();

		return new Promise((resolve, reject) => {
			let buffer = "";

			// @ts-ignore - Bun global
			Bun.connect({
				hostname,
				port,
				socket: {
					data(socket: any, data: any) {
						buffer += new TextDecoder().decode(data);

						const newlineIndex = buffer.indexOf("\n");
						if (newlineIndex !== -1) {
							const line = buffer.slice(0, newlineIndex).trim();
							socket.end();
							try {
								resolve(JSON.parse(line));
							} catch (e) {
								reject(e);
							}
						}
					},
					open(socket: any) {
						const requestLine = JSON.stringify(request) + "\n";
						socket.write(authLine + requestLine);
					},
					error(_socket: any, error: Error) {
						reject(error);
					},
					close(_socket: any) {
						if (buffer && !buffer.includes("\n")) {
							reject(new Error("Connection closed without complete response"));
						}
					},
				},
			});
		});
	}

	async subscribe(
		callback: (event: any) => void,
		options?: SubscriptionOptions,
	): Promise<() => void> {
		// Parse socket address
		const [hostname, portStr] = this.socketAddr.split(":");
		const port = parseInt(portStr, 10);
		const authLine = await this.authLine();

		let socketInstance: any = null;
		let buffer = "";

		// Subscribe to relevant events
		const subscribeRequest = {
			Subscribe: {
				event_types: options?.event_types ?? DEFAULT_EVENT_SUBSCRIPTION,
				filter: options?.filter ?? null,
			},
		};

		// @ts-ignore - Bun global
		socketInstance = await Bun.connect({
			hostname,
			port,
			socket: {
				data(_socket: any, data: any) {
					buffer += new TextDecoder().decode(data);

					let newlineIndex: number;
					while ((newlineIndex = buffer.indexOf("\n")) !== -1) {
						const line = buffer.slice(0, newlineIndex).trim();
						buffer = buffer.slice(newlineIndex + 1);

						if (line) {
							try {
								const response = JSON.parse(line);

								// Handle DaemonResponse variants
								if (response === "Subscribed" || response.Subscribed !== undefined) {
									// Subscription acknowledgment, don't forward
								} else if (response.Event) {
									// Event message, forward to callback
									callback(response.Event);
								} else if (response.LogMessage) {
									// Log message, forward to callback
									callback(response.LogMessage);
								} else {
									console.warn(
										"[TcpSocketTransport] Unexpected response:",
										response,
									);
								}
							} catch (e) {
								console.error("[TcpSocketTransport] Parse error:", e);
							}
						}
					}
				},
				open(socket: any) {
					// Send subscription request once connected
					socket.write(authLine + JSON.stringify(subscribeRequest) + "\n");
				},
				error(_socket: any, error: Error) {
					console.error("[TcpSocketTransport] Socket error:", error);
				},
				close(_socket: any) {
					console.log("[TcpSocketTransport] Connection closed");
				},
			},
		});

		// Return unsubscribe function
		return () => {
			if (socketInstance) {
				socketInstance.end();
			}
		};
	}
}

/**
 * HTTP transport for browser environments talking to sd-server.
 *
 * RPC requests are POSTed to `${baseUrl}/rpc` as JSON. Subscriptions open
 * an EventSource against `${baseUrl}/events` — sd-server bridges the
 * daemon's event stream into SSE messages so the browser receives Event
 * and LogMessage payloads in real time.
 */
export class HttpTransport implements Transport {
	private baseUrl: string;
	// Single shared EventSource for all subscribers. Browsers cap HTTP/1.1
	// connections at 6 per origin; opening one EventSource per subscription
	// exhausts the pool and stalls RPC POSTs. The daemon's `/events` stream
	// is already a broadcast of every event, so we multiplex here and let
	// subscribers filter client-side.
	private sharedSource: EventSource | null = null;
	private sharedCallbacks = new Set<(event: any, isLog: boolean) => void>();

	constructor(baseUrl: string = "") {
		// Strip trailing slash so `${baseUrl}/rpc` is well-formed.
		this.baseUrl = baseUrl.replace(/\/$/, "");
	}

	async sendRequest(request: any): Promise<any> {
		const response = await fetch(`${this.baseUrl}/rpc`, {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify(request),
		});

		if (!response.ok) {
			const text = await response.text().catch(() => "");
			throw new Error(
				`RPC ${response.status} ${response.statusText}${text ? `: ${text}` : ""}`,
			);
		}

		return await response.json();
	}

	async subscribe(
		callback: (event: any) => void,
		options?: SubscriptionOptions,
	): Promise<() => void> {
		// The daemon filters by variant and resource type for the other
		// transports. The shared stream carries everything, so a thumbnail
		// subscriber would otherwise see thumbstrip completions for the same
		// record and treat them as bakes.
		const eventTypes = options?.event_types ?? [];
		const resourceType = options?.filter?.resource_type ?? null;
		const filtered = (event: any, isLog: boolean) => {
			if (isLog) return callback(event);
			const variant =
				typeof event === "string" ? event : Object.keys(event ?? {})[0];
			if (eventTypes.length > 0 && !eventTypes.includes(variant)) return;
			if (resourceType !== null) {
				const body = typeof event === "object" ? event?.[variant] : null;
				if (body?.resource_type !== resourceType) return;
			}
			callback(event);
		};
		this.sharedCallbacks.add(filtered);
		this.ensureSharedSource();

		return () => {
			this.sharedCallbacks.delete(filtered);
			if (this.sharedCallbacks.size === 0 && this.sharedSource) {
				this.sharedSource.close();
				this.sharedSource = null;
			}
		};
	}

	private ensureSharedSource() {
		if (this.sharedSource) return;

		const source = new EventSource(`${this.baseUrl}/events`);

		source.onmessage = (e) => {
			let parsed: any;
			try {
				parsed = JSON.parse(e.data);
			} catch (err) {
				console.error("[HttpTransport] Failed to parse SSE event:", err);
				return;
			}

			if (!parsed || typeof parsed !== "object") return;

			// Match the shape the existing transports forward: callback gets
			// the inner Event payload (or LogMessage payload), not the
			// DaemonResponse envelope.
			let payload: any | undefined;
			if (parsed.Event !== undefined) {
				payload = parsed.Event;
			} else if (parsed.LogMessage !== undefined) {
				payload = parsed.LogMessage;
			} else {
				return;
			}
			const isLog = parsed.Event === undefined;

			for (const cb of this.sharedCallbacks) {
				try {
					cb(payload, isLog);
				} catch (err) {
					console.error("[HttpTransport] Subscriber callback threw:", err);
				}
			}
		};

		source.onerror = (e) => {
			// EventSource auto-reconnects on transient failures. We log once
			// and let the browser retry — there's nothing useful to do at
			// this layer beyond surfacing it.
			console.warn("[HttpTransport] SSE connection error", e);
		};

		this.sharedSource = source;
	}
}

/**
 * Unix socket transport for Bun/Node environments
 * Note: This won't work in browser, use TauriTransport instead
 */
export class UnixSocketTransport implements Transport {
	constructor(private socketPath: string) {}

	async sendRequest(request: any): Promise<any> {
		// This uses Bun.connect which only works in Bun runtime
		// @ts-ignore - Bun global
		const socket = await Bun.connect({
			unix: this.socketPath,
		});

		const requestLine = JSON.stringify(request) + "\n";
		await socket.write(requestLine);

		// Read response
		const reader = socket.reader;
		let buffer = "";

		for await (const chunk of reader) {
			buffer += new TextDecoder().decode(chunk);

			const newlineIndex = buffer.indexOf("\n");
			if (newlineIndex !== -1) {
				const line = buffer.slice(0, newlineIndex).trim();
				socket.end();
				return JSON.parse(line);
			}
		}

		throw new Error("Connection closed without response");
	}

	async subscribe(
		callback: (event: any) => void,
		options?: SubscriptionOptions,
	): Promise<() => void> {
		// @ts-ignore - Bun global
		const socket = await Bun.connect({
			unix: this.socketPath,
		});

		// Subscribe to relevant events (excludes spammy LogMessage/JobProgress)
		const subscribeRequest = {
			Subscribe: {
				event_types: options?.event_types ?? DEFAULT_EVENT_SUBSCRIPTION,
				filter: options?.filter ?? null,
			},
		};

		await socket.write(JSON.stringify(subscribeRequest) + "\n");

		// Listen for events
		const reader = socket.reader;
		let buffer = "";

		(async () => {
			for await (const chunk of reader) {
				buffer += new TextDecoder().decode(chunk);

				const lines = buffer.split("\n");
				buffer = lines.pop() || "";

				for (const line of lines) {
					if (!line.trim()) continue;

					try {
						const response = JSON.parse(line);
						if ("Event" in response) {
							callback(response.Event);
						}
					} catch (error) {
						console.error("Failed to parse event:", error);
					}
				}
			}
		})();

		return () => socket.end();
	}
}
