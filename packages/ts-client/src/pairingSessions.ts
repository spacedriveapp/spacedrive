import type {
  PairingSessionSummary,
  SerializablePairingState,
} from "./generated/types";

// The core lists pairing sessions in no particular order and keeps ended ones
// for a while, so a screen must never pick a session by its position.

/** A join in progress on this screen. */
export interface JoinAttempt {
  /** Sessions that were open when the join was sent, unset until then. */
  earlierIds?: string[];
}

/** The reason a pairing session failed, or null if it has not. */
export function pairingFailure(
  state: SerializablePairingState | undefined,
): string | null {
  return typeof state === "object" ? state.Failed.reason : null;
}

/** Whether this device joined the session and the handshake is not over. */
function isOpenJoin({ state }: PairingSessionSummary): boolean {
  return (
    state === "Scanning" ||
    state === "Connecting" ||
    state === "Authenticating" ||
    state === "ExchangingKeys" ||
    state === "ChallengeReceived" ||
    state === "ResponsePending" ||
    state === "ResponseSent" ||
    // The device that shows the code has this state too, see `generatedId`
    state === "EstablishingSession"
  );
}

/** The IDs to pass as `earlierIds` when a join is sent. */
export function openJoinIds(sessions: PairingSessionSummary[]): string[] {
  return sessions.filter(isOpenJoin).map((session) => session.id);
}

/**
 * The session of a running join. The join reports no session ID until it ends,
 * but the core refuses to join a session that is already open, so the session
 * is the open one that was not open before.
 */
export function findJoinSession(
  sessions: PairingSessionSummary[],
  attempt: JoinAttempt | null,
  generatedId: string | undefined,
): PairingSessionSummary | undefined {
  const earlierIds = attempt?.earlierIds;
  if (!earlierIds) return undefined;
  return sessions.find(
    (session) =>
      isOpenJoin(session) &&
      session.id !== generatedId &&
      !earlierIds.includes(session.id),
  );
}

/**
 * The sessions to cancel when the join screen is cleared or starts over: failed
 * joins, the running one, and the completed one with the device just paired.
 */
export function joinSessionsToCancel(
  sessions: PairingSessionSummary[],
  attempt: JoinAttempt | null,
  generatedId: string | undefined,
  pairedDeviceId?: string,
): string[] {
  const running = findJoinSession(sessions, attempt, generatedId);
  return sessions
    .filter(
      (session) =>
        session.id !== generatedId &&
        (session === running ||
          pairingFailure(session.state) !== null ||
          (session.state === "Completed" &&
            pairedDeviceId !== undefined &&
            session.remote_device_id === pairedDeviceId)),
    )
    .map((session) => session.id);
}

/** Sessions opened for a code whose ID has not been reported yet. */
export function unreportedCodeSessions(
  sessions: PairingSessionSummary[],
  earlierIds: string[],
): string[] {
  return sessions
    .filter(
      (session) =>
        session.state === "WaitingForConnection" &&
        !earlierIds.includes(session.id),
    )
    .map((session) => session.id);
}
