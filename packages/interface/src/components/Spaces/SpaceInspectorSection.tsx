import {t as translateMessage} from "../../i18n";
import {Planet} from '@phosphor-icons/react';
import type {File} from '@sd/ts-client';
import {Button} from '@spacedrive/primitives';
import {InfoRow, Section} from '../Inspector/Inspector';
import {useSpaceSettingsDialog} from './SpaceDialogs';
import {useSpaceAt} from './useSpaces';

/** A folder's space, when it is the root of one, with its settings. */
export function SpaceInspectorSection({file}: {file: File}) {
	const path =
		file.kind === 'Directory' && file.is_local && 'Physical' in file.sd_path
			? file.sd_path.Physical.path
			: null;
	const space = useSpaceAt(path);
	const openSettings = useSpaceSettingsDialog();
	if (!space) return null;
	const usedBy = space.used_by ?? [];

	return (
		<Section title={translateMessage("Space")} icon={Planet}>
			<InfoRow label={translateMessage("Name")} value={space.name} />
			<InfoRow
				label={translateMessage("Kind")}
				value={space.kind === 'workspace' ? 'Workspace' : 'Folder'}
			/>
			<InfoRow
				label={translateMessage("Content indexing")}
				value={space.content_indexing ? 'On' : 'Off'}
			/>
			<InfoRow label={translateMessage("Versioning")} value={space.versioning ? 'On' : 'Off'} />
			{usedBy.length > 0 && <InfoRow label="Used by" value={usedBy.join(', ')} />}
			<Button
				type="button"
				variant="gray"
				size="sm"
				className="w-full"
				onClick={() => openSettings(space)}
			>
				{translateMessage("Space settings…")}</Button>
		</Section>
	);
}
