import type {LibraryQuery, NetworkStatus} from '@sd/ts-client';

export function isDirectLanPeer(status: NetworkStatus | undefined): boolean {
	return (
		!!status?.lan_target?.device_id &&
		!!status.lan_target.device_slug &&
		!status.relay_url &&
		status.connected_devices > 0 &&
		status.lan_route === 'direct(' + status.lan_target.address + ')'
	);
}

type CopyResult = Extract<
	LibraryQuery,
	{type: 'jobs.get_copy_metadata'}
>['output'];

/** A completed outer job can still contain a failed copy. */
export function copyResultError(result: CopyResult): string | null {
	if (result.error) return result.error;
	const copies = result.metadata?.files;
	if (!copies?.length) return 'The receiver has not confirmed this file.';
	const failed = copies.find(
		(file) => file.status !== 'completed' || !!file.error
	);
	return failed
		? (failed.error ??
				'The receiver did not confirm this file. Check for an existing filename.')
		: null;
}
