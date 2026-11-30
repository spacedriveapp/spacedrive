import { useCallback, useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { Event } from "@sd/ts-client";
import { useSpacedriveClient } from "../contexts/SpacedriveContext";

const CLIENT_EVENTS = [
	"ClientRegistered",
	"ClientConsentRequested",
	"ClientRevoked",
];

/**
 * Calls `handler` for every registered-client event the daemon sends. The
 * handler is read through a ref so callers can pass an inline function
 * without resubscribing on each render.
 */
export function useClientEvents(handler: (event: Event) => void) {
	const client = useSpacedriveClient();
	const handlerRef = useRef(handler);
	handlerRef.current = handler;

	useEffect(() => {
		let cancelled = false;
		let unsubscribe: (() => void) | undefined;

		client
			.subscribeFiltered({ event_types: CLIENT_EVENTS }, (event) =>
				handlerRef.current(event),
			)
			.then((unsub) => {
				if (cancelled) {
					unsub();
				} else {
					unsubscribe = unsub;
				}
			});

		return () => {
			cancelled = true;
			unsubscribe?.();
		};
	}, [client]);
}

/** Marks every clients list and prompt list stale so open views refetch. */
export function useInvalidateClients() {
	const queryClient = useQueryClient();

	return useCallback(() => {
		queryClient.invalidateQueries({ queryKey: ["clients.list"] });
		queryClient.invalidateQueries({ queryKey: ["clients.prompts.list"] });
		queryClient.invalidateQueries({ queryKey: ["clients.prompts.get"] });
	}, [queryClient]);
}
