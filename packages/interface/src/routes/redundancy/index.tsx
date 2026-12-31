/**
 * Protection dashboard
 *
 * Shows library-wide replication score, per-volume redundancy bars,
 * and an at-risk data callout.
 */

import {ArrowRight, ShieldCheck, Warning} from '@phosphor-icons/react';
import {WIRE_METHODS, type LibraryQuery} from '@sd/ts-client';
import {motion} from 'framer-motion';
import {useMemo, useState} from 'react';
import {useNavigate} from 'react-router-dom';
import {
	useLibraryMutation,
	useLibraryQuery,
	useSpacedriveClient
} from '../../contexts/SpacedriveContext';
import {t as translateMessage} from '../../i18n';
import {TopBarItem, TopBarPortal} from '../../TopBar';
import {RedundancyVolumeBar} from './components/RedundancyVolumeBar';

function formatBytes(bytes: number): string {
	if (bytes === 0) return '0 B';
	const k = 1024;
	const sizes = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
	const i = Math.floor(Math.log(bytes) / Math.log(k));
	return `${(bytes / Math.pow(k, i)).toFixed(1)} ${sizes[i]}`;
}

export function RedundancyDashboard() {
	const navigate = useNavigate();

	const client = useSpacedriveClient();
	const [updating, setUpdating] = useState(false);
	const [refreshError, setRefreshError] = useState('');
	const {mutateAsync: track} = useLibraryMutation('sources.track');
	const sources = useLibraryQuery({
		type: 'sources.list',
		input: {data_type: 'filesystem', include_hidden: false}
	});
	const {data, isLoading, error, refetch} = useLibraryQuery(
		{
			type: 'redundancy.summary',
			input: {}
		},
		{retry: 1}
	);

	async function refreshStatistics() {
		if (updating) return;
		setUpdating(true);
		setRefreshError('');
		try {
			for (const source of sources.data ?? []) {
				if (
					!source.attached ||
					source.device_id ||
					!source.root ||
					source.data_type !== 'filesystem'
				)
					continue;
				const result = await track({
					path: source.root,
					name: source.name,
					overrides: {}
				});
				if (!result.job_id) continue;
				let complete = false;
				for (let i = 0; i < 120; i++) {
					await new Promise((resolve) => setTimeout(resolve, 500));
					type Job = Extract<LibraryQuery, {type: 'jobs.info'}>;
					const job = await client.execute<
						Job['input'],
						Job['output']
					>(WIRE_METHODS.libraryQueries['jobs.info'], {
						job_id: result.job_id
					});
					if (job?.status === 'completed') {
						complete = true;
						break;
					}
					if (job?.status === 'failed' || job?.status === 'cancelled')
						throw new Error(
							job.error_message ?? 'Indexing did not complete.'
						);
				}
				if (!complete)
					throw new Error(
						'Indexing continues in Activity. Refresh statistics after it completes.'
					);
			}
			const result = await refetch();
			if (result.error) throw result.error;
		} catch (error) {
			setRefreshError(
				error instanceof Error ? error.message : String(error)
			);
		} finally {
			setUpdating(false);
		}
	}

	const scorePercent = useMemo(() => {
		if (!data) return 0;
		return Math.round(data.library_totals.replication_score * 100);
	}, [data]);

	const scoreColor =
		scorePercent >= 75
			? 'text-status-success'
			: scorePercent >= 40
				? 'text-status-warning'
				: 'text-status-error';

	const topBarTitle = useMemo(
		() => (
			<div className="flex items-center gap-2">
				<ShieldCheck size={20} weight="bold" className="text-ink" />
				<h1 className="text-ink text-xl font-bold">
					{translateMessage('Protection')}
				</h1>
			</div>
		),
		[]
	);

	if (isLoading || !data) {
		return (
			<>
				<TopBarPortal
					left={
						<TopBarItem
							id="redundancy-title"
							label={translateMessage('Protection')}
							priority="high"
						>
							{topBarTitle}
						</TopBarItem>
					}
				/>
				<div className="text-ink-dull flex h-full items-center justify-center">
					{isLoading ? (
						translateMessage('Loading protection data...')
					) : (
						<button type="button" onClick={() => refetch()}>
							{translateMessage(
								'Unable to load protection statistics. Retry'
							)}
							<span className="block text-xs">
								{error instanceof Error ? error.message : ''}
							</span>
						</button>
					)}
				</div>
			</>
		);
	}

	const {library_totals, volumes} = data;
	const totalAtRiskFiles = volumes.reduce(
		(sum, v) => sum + v.at_risk_file_count,
		0
	);

	return (
		<>
			<TopBarPortal
				left={
					<TopBarItem
						id="redundancy-title"
						label={translateMessage('Protection')}
						priority="high"
					>
						{topBarTitle}
					</TopBarItem>
				}
			/>

			<div className="flex h-full flex-col overflow-hidden">
				<div className="flex-1 space-y-4 overflow-auto p-4">
					<section className="border-app-line rounded-lg border p-3 text-sm">
						<button
							type="button"
							className="text-accent float-right"
							disabled={updating}
							onClick={refreshStatistics}
						>
							{updating
								? translateMessage('Updating indexes…')
								: translateMessage('Refresh statistics')}
						</button>
						<p>
							{translateMessage('Online volumes in this library')}
						</p>
						<p className="text-ink-dull text-xs">
							{translateMessage(
								'Copies on two partitions of the same disk do not protect against disk failure. Offline catalogs and remote indexes are excluded.'
							)}
						</p>
						{refreshError && <p role="status">{refreshError}</p>}
					</section>

					{/* Replication Score + At-Risk Summary */}
					<div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
						{/* Replication Score Card */}
						<div className="border-app-line bg-app-box/50 flex items-center gap-4 rounded-lg border p-4">
							<div className="flex flex-col items-center">
								<motion.span
									className={`text-4xl font-bold ${scoreColor}`}
									initial={{opacity: 0, scale: 0.5}}
									animate={{opacity: 1, scale: 1}}
									transition={{duration: 0.4}}
								>
									{scorePercent}%
								</motion.span>
								<span className="text-ink-dull text-xs">
									{translateMessage('Cross-volume coverage')}
								</span>
							</div>
							<div className="text-ink-dull flex-1 space-y-1 text-xs">
								<div>
									<span className="text-ink">
										{formatBytes(
											library_totals.total_redundant_bytes
										)}
									</span>{' '}
									safely replicated
								</div>
								<div>
									<span className="text-ink">
										{formatBytes(
											library_totals.total_at_risk_bytes
										)}
									</span>{' '}
									at risk (single copy)
								</div>
								<div>
									<span className="text-ink">
										{formatBytes(
											library_totals.total_unique_content_bytes
										)}
									</span>{' '}
									unique content total
								</div>
							</div>
						</div>

						{/* At-Risk Callout */}
						<button
							onClick={() => navigate('/redundancy/at-risk')}
							className="border-status-warning/30 bg-status-warning/5 hover:bg-status-warning/10 flex items-center gap-4 rounded-lg border p-4 text-left transition-colors"
						>
							<Warning
								size={32}
								weight="fill"
								className="text-status-warning flex-shrink-0"
							/>
							<div className="flex-1">
								<div className="text-ink text-sm font-medium">
									{totalAtRiskFiles.toLocaleString()} files at
									risk
								</div>
								<div className="text-ink-dull text-xs">
									{formatBytes(
										library_totals.total_at_risk_bytes
									)}{' '}
									of data exists on only one volume
								</div>
							</div>
							<ArrowRight
								size={16}
								className="text-ink-dull flex-shrink-0"
							/>
						</button>
					</div>

					{/* Per-Volume Redundancy Bars */}
					<div>
						<h2 className="text-ink-dull mb-2 text-sm font-medium">
							{translateMessage('Per-Volume Breakdown')}
						</h2>
						<div className="space-y-2">
							{volumes.length === 0 ? (
								<div className="border-app-line bg-app-box/50 text-ink-dull rounded-lg border p-6 text-center text-sm">
									No volumes with indexed content found. Track
									storage to see its protection state.
								</div>
							) : (
								volumes.map((vol) => (
									<RedundancyVolumeBar
										key={vol.volume_uuid}
										volumeUuid={vol.volume_uuid}
										displayName={vol.display_name}
										totalBytes={vol.total_bytes}
										atRiskBytes={vol.at_risk_bytes}
										atRiskFileCount={vol.at_risk_file_count}
										redundantBytes={vol.redundant_bytes}
										redundantFileCount={
											vol.redundant_file_count
										}
										totalFileCount={vol.total_file_count}
									/>
								))
							)}
						</div>
					</div>

					{/* Quick Actions */}
					<div className="flex gap-2">
						<button
							onClick={() => navigate('/redundancy/compare')}
							className="border-app-line bg-app-box/50 text-ink hover:bg-app-hover rounded-lg border px-4 py-2 text-sm transition-colors"
						>
							{translateMessage('Compare Volumes')}
						</button>
						<button
							onClick={() => navigate('/redundancy/at-risk')}
							className="border-app-line bg-app-box/50 text-ink hover:bg-app-hover rounded-lg border px-4 py-2 text-sm transition-colors"
						>
							{translateMessage('View At-Risk Files')}
						</button>
						<button
							onClick={() => navigate('/redundancy/duplicates')}
							className="border-app-line bg-app-box/50 text-ink hover:bg-app-hover rounded-lg border px-4 py-2 text-sm transition-colors"
						>
							{translateMessage('Find Duplicates')}
						</button>
					</div>
				</div>
			</div>
		</>
	);
}
