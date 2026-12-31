import {describe, expect, test} from 'bun:test';
import {
	findJoinSession,
	joinSessionsToCancel,
	openJoinIds,
	pairingFailure,
	unreportedCodeSessions,
	type PairingSessionSummary
} from '@sd/ts-client';

const session = (
	id: string,
	state: PairingSessionSummary['state'],
	remote_device_id: string | null = null
): PairingSessionSummary => ({id, state, remote_device_id, expires_at: null});

const failed = (id: string) => session(id, {Failed: {reason: `${id} failed`}});

/** Runs a check on the list in both orders, since the core does not sort it. */
const inBothOrders = (
	sessions: PairingSessionSummary[],
	check: (sessions: PairingSessionSummary[]) => void
) => {
	check(sessions);
	check([...sessions].reverse());
};

describe('findJoinSession', () => {
	test('skips failed, completed and generated sessions', () => {
		inBothOrders(
			[
				failed('old'),
				session('done', 'Completed', 'device'),
				session('code', 'EstablishingSession'),
				session('waiting', 'WaitingForConnection'),
				session('join', 'Scanning')
			],
			(sessions) => {
				expect(findJoinSession(sessions, {earlierIds: []}, 'code')?.id).toBe('join');
			}
		);
	});

	test('skips a join that was open before this one', () => {
		const other = session('other', 'Scanning');
		const earlierIds = openJoinIds([other, failed('old')]);
		expect(earlierIds).toEqual(['other']);
		inBothOrders([other, session('join', 'ResponseSent')], (sessions) => {
			expect(findJoinSession(sessions, {earlierIds}, undefined)?.id).toBe('join');
		});
	});

	test('finds a retry of the same code when its failed session was not canceled', () => {
		const earlierIds = openJoinIds([failed('same')]);
		const retry = [session('same', 'Scanning')];
		expect(findJoinSession(retry, {earlierIds}, undefined)?.id).toBe('same');
	});

	test('finds nothing unless a join was sent', () => {
		const sessions = [session('other', 'Scanning')];
		expect(findJoinSession(sessions, null, undefined)).toBeUndefined();
		expect(findJoinSession(sessions, {}, undefined)).toBeUndefined();
	});
});

describe('joinSessionsToCancel', () => {
	test('cancels failed joins but keeps the generated session', () => {
		inBothOrders(
			[failed('code'), failed('old'), session('done', 'Completed', 'device')],
			(sessions) => {
				expect(joinSessionsToCancel(sessions, null, 'code')).toEqual(['old']);
			}
		);
	});

	test('cancels the running join and not one from elsewhere', () => {
		inBothOrders(
			[session('other', 'Scanning'), session('join', 'Scanning')],
			(sessions) => {
				expect(
					joinSessionsToCancel(sessions, {earlierIds: ['other']}, undefined)
				).toEqual(['join']);
			}
		);
	});

	test('cancels the completed session of the device just paired', () => {
		inBothOrders(
			[session('done', 'Completed', 'device'), session('older', 'Completed', 'another')],
			(sessions) => {
				expect(joinSessionsToCancel(sessions, null, undefined, 'device')).toEqual([
					'done'
				]);
			}
		);
	});
});

test('an unreported code is the waiting session that was not there before', () => {
	inBothOrders(
		[
			session('earlier', 'WaitingForConnection'),
			session('new', 'WaitingForConnection'),
			session('join', 'Scanning')
		],
		(sessions) => {
			expect(unreportedCodeSessions(sessions, ['earlier'])).toEqual(['new']);
		}
	);
});

test('pairingFailure gives a reason only for a failed session', () => {
	expect(pairingFailure({Failed: {reason: 'The pairing code expired'}})).toBe(
		'The pairing code expired'
	);
	expect(pairingFailure('Completed')).toBeNull();
	expect(pairingFailure(undefined)).toBeNull();
});
