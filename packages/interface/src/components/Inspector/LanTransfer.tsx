import {WIRE_METHODS, type File, type LibraryQuery} from '@sd/ts-client';
import {useEffect, useRef, useState} from 'react';
import {
	useCoreQuery,
	useLibraryMutation,
	useLibraryQuery,
	useSpacedriveClient
} from '../../contexts/SpacedriveContext';
import {t as translateMessage} from '../../i18n';
import {copyResultError, isDirectLanPeer} from './lanTransferState';

/** Send a local file to an existing source on the explicitly pinned LAN peer. */
export function LanTransfer({file}: {file: File}) {
	const client = useSpacedriveClient();
	const status = useCoreQuery(
		{type: 'network.status', input: null},
		{refetchInterval: 2500}
	);
	const sources = useLibraryQuery(
		{
			type: 'sources.list',
			input: {data_type: 'filesystem', include_hidden: false}
		},
		{refetchInterval: 5000}
	);
	const {mutateAsync: copy} = useLibraryMutation('files.copy');
	const [destination, setDestination] = useState('');
	const [message, setMessage] = useState('');
	const [busy, setBusy] = useState(false);
	const version = useRef(0);
	useEffect(() => {
		version.current++;
		setBusy(false);
		setMessage('');
		return () => {
			version.current++;
		};
	}, [file.id]);
	const peer = status.data?.lan_target;
	const roots =
		sources.data?.filter(
			(source) =>
				!!peer?.device_id &&
				source.device_id === peer.device_id &&
				source.attached &&
				!!source.root
		) ?? [];
	const selected =
		roots.find((source) => source.id === destination) ?? roots[0];
	const direct = isDirectLanPeer(status.data);

	async function query<T extends LibraryQuery['type']>(
		type: T,
		input: Extract<LibraryQuery, {type: T}>['input']
	) {
		return client.execute<
			typeof input,
			Extract<LibraryQuery, {type: T}>['output']
		>(WIRE_METHODS.libraryQueries[type], input);
	}
	async function send() {
		if (busy || !direct || !selected?.root || !peer?.device_slug) return;
		const current = version.current;
		const libraryId = client.getCurrentLibraryId();
		const cancelled = () =>
			current !== version.current ||
			libraryId !== client.getCurrentLibraryId();
		setBusy(true);
		setMessage(translateMessage('Sending…'));
		try {
			const fresh = await status.refetch();
			if (
				!isDirectLanPeer(fresh.data) ||
				fresh.data?.lan_target?.device_id !== peer.device_id
			)
				throw new Error('The direct connection is unavailable.');
			const job = await copy({
				sources: {paths: [file.sd_path]},
				destination: {
					Physical: {
						device_slug: peer.device_slug,
						path: selected.root
					}
				},
				overwrite: false,
				verify_checksum: true,
				preserve_timestamps: false,
				move_files: false,
				copy_method: 'Auto',
				on_conflict: null
			});
			for (let attempt = 0; attempt < 300 && !cancelled(); attempt++) {
				await new Promise((resolve) => setTimeout(resolve, 650));
				if (cancelled()) return;
				const info = await query('jobs.info', {job_id: job.id});
				if (info?.status === 'completed') {
					const result = await query('jobs.get_copy_metadata', {
						job_id: job.id
					});
					const failure = copyResultError(result);
					if (failure) throw new Error(failure);
					if (!cancelled())
						setMessage(
							'Completed. The receiver confirmed this file.'
						);
					return;
				}
				if (info?.status === 'failed' || info?.status === 'cancelled')
					throw new Error(
						info.error_message ?? 'Transfer did not complete.'
					);
			}
			if (!cancelled())
				setMessage('Check Activity for the transfer result.');
		} catch (error) {
			if (!cancelled())
				setMessage(
					error instanceof Error ? error.message : String(error)
				);
		} finally {
			if (!cancelled()) setBusy(false);
		}
	}
	if (
		!peer ||
		!file.is_local ||
		!('Physical' in file.sd_path) ||
		file.kind !== 'File'
	)
		return null;
	return (
		<section className="border-app-line bg-app-box space-y-2 rounded-lg border p-3 text-xs">
			<p
				className={
					direct ? 'text-status-success' : 'text-status-warning'
				}
			>
				{direct
					? translateMessage(
							'Direct LAN connection. Relays disabled.'
						)
					: translateMessage('Waiting for the paired LAN device…')}
			</p>
			<p>{peer.device_name ?? peer.address}</p>
			<label className="block">
				{translateMessage('Destination source')}
				<select
					className="bg-app w-full rounded p-1"
					disabled={busy}
					value={selected?.id ?? ''}
					onChange={(event) => setDestination(event.target.value)}
				>
					{!roots.length && (
						<option value="">
							{translateMessage(
								'No destination source available'
							)}
						</option>
					)}
					{roots.map((source) => (
						<option key={source.id} value={source.id}>
							{source.name}
						</option>
					))}
				</select>
			</label>
			<p className="text-ink-dull break-all">{selected?.root}</p>
			<button
				type="button"
				className="bg-accent w-full rounded p-2 text-white disabled:opacity-50"
				disabled={!direct || !selected || busy}
				onClick={send}
			>
				{busy
					? translateMessage('Sending…')
					: translateMessage('Send to device')}
			</button>
			<p className="text-ink-dull">
				{translateMessage(
					'Existing files are kept. Rename before sending another copy.'
				)}
			</p>
			{message && (
				<p role="status" className="break-words">
					{translateMessage(message)}
				</p>
			)}
		</section>
	);
}
