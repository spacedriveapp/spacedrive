import type {
	CopyFileStatus,
	CopyMetadataOutput,
	NetworkStatus
} from '@sd/ts-client';
import {expect, test} from 'bun:test';
import {copyResultError, isDirectLanPeer} from './lanTransferState';

const direct: NetworkStatus = {
	running: true,
	node_id: 'local-node',
	addresses: ['10.42.0.10:47963'],
	paired_devices: 1,
	connected_devices: 1,
	version: 'test',
	relay_url: null,
	lan_route: 'direct(10.42.0.11:47963)',
	lan_target: {
		device_id: 'peer-device',
		device_slug: 'peer',
		device_name: 'Peer',
		address: '10.42.0.11:47963'
	}
};

test('sending requires the pinned direct endpoint and a paired device', () => {
	expect(isDirectLanPeer(direct)).toBe(true);
	expect(isDirectLanPeer(undefined)).toBe(false);
	expect(
		isDirectLanPeer({...direct, relay_url: 'https://relay.example'})
	).toBe(false);
	expect(
		isDirectLanPeer({...direct, lan_route: 'direct(10.42.0.12:47963)'})
	).toBe(false);
	expect(isDirectLanPeer({...direct, connected_devices: 0})).toBe(false);
	expect(isDirectLanPeer({...direct, lan_target: null})).toBe(false);
	expect(
		isDirectLanPeer({
			...direct,
			lan_target: {...direct.lan_target!, device_id: null}
		})
	).toBe(false);
});

function result(
	status: CopyFileStatus,
	error: string | null = null
): CopyMetadataOutput {
	return {
		error: null,
		metadata: {
			strategy: null,
			total_bytes: 4,
			total_file_count: 1,
			is_move_operation: false,
			file_objects: [],
			files: [
				{
					source_path: {
						Physical: {
							device_slug: 'local',
							path: '/source/file.txt'
						}
					},
					dest_path: {
						Physical: {device_slug: 'peer', path: '/inbox/file.txt'}
					},
					status,
					error,
					entry_id: null,
					is_directory: false,
					size_bytes: 4
				}
			]
		}
	};
}

test('a completed outer job with a failed or skipped copy is not success', () => {
	expect(copyResultError(result('completed'))).toBeNull();
	for (const state of [
		'pending',
		'copying',
		'failed',
		'skipped'
	] satisfies CopyFileStatus[]) {
		expect(copyResultError(result(state))).not.toBeNull();
	}
	expect(
		copyResultError(result('completed', 'receiver rejected the file'))
	).toBe('receiver rejected the file');
	expect(copyResultError({metadata: null, error: null})).not.toBeNull();
	expect(
		copyResultError({metadata: null, error: 'metadata unavailable'})
	).toBe('metadata unavailable');
});
