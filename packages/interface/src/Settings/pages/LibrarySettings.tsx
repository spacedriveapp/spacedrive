import {t as translateMessage} from "../../i18n";
import { useState } from "react";
import { Slider } from "@spacedrive/primitives";
import {
	Section,
	SectionRows,
	SelectSettingItem,
	SettingItem,
	SettingsEmptyState,
	SettingsPageContent,
	SettingsSkeleton,
	ToggleSettingItem,
} from "../Layout";
import { useLibraryConfig } from "../useConfig";
import { libraryDefaults } from "../../routes/explorer/components/addToLibrary";

function ThumbnailQualityItem({
	value,
	onCommit,
}: {
	value: number;
	onCommit: (value: number) => void;
}) {
	// Once touched the slider drives itself, so committing a value doesn't
	// snap the handle back while the config query catches up.
	const [local, setLocal] = useState<number | null>(null);
	const shown = local ?? value;

	return (
		<SettingItem
			label={translateMessage("Thumbnail Quality")}
			description={translateMessage("Quality setting for generated thumbnails (1-100)")}
		>
			<div className="flex w-44 items-center gap-3">
				<Slider
					className="flex-1"
					min={1}
					max={100}
					step={1}
					value={[shown]}
					onValueChange={([next]) => setLocal(next)}
					onValueCommit={([next]) => onCommit(next)}
				/>
				<span className="w-7 text-right text-xs tabular-nums text-ink-dull">
					{shown}
				</span>
			</div>
		</SettingItem>
	);
}

export function LibrarySettings() {
	const { libraryId, config, isLoading, update } = useLibraryConfig();

	if (!libraryId) {
		return (
			<SettingsPageContent>
				<Section
					title={translateMessage("Library")}
					description={translateMessage("Configure settings for the current library.")}
				>
					<SettingsEmptyState
						title={translateMessage("No library selected")}
						description={translateMessage("Open or create a library to configure it.")}
					/>
				</Section>
			</SettingsPageContent>
		);
	}

	if (isLoading || !config) return <SettingsSkeleton />;

	const adding = libraryDefaults(config.adding);

	return (
		<SettingsPageContent>
			<Section
				title={translateMessage("Media")}
				description={translateMessage("How Spacedrive previews and understands your files.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("Generate Thumbnails")}
						description={translateMessage("Create preview images for media files")}
						value={config.generate_thumbnails}
						onChange={(generate_thumbnails) => update({ generate_thumbnails })}
					/>
					<ThumbnailQualityItem
						value={config.thumbnail_quality}
						onCommit={(thumbnail_quality) => update({ thumbnail_quality })}
					/>
					<ToggleSettingItem
						label={translateMessage("AI Tagging")}
						description={translateMessage("Enable AI-powered automatic tagging")}
						value={config.enable_ai_tagging}
						onChange={(enable_ai_tagging) => update({ enable_ai_tagging })}
					/>
				</SectionRows>
			</Section>

			<Section
				title={translateMessage("Sync & Security")}
				description={translateMessage("How this library travels between your devices.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("Sync Enabled")}
						description={translateMessage("Sync this library across devices")}
						value={config.sync_enabled}
						onChange={(sync_enabled) => update({ sync_enabled })}
					/>
					<ToggleSettingItem
						label={translateMessage("Encryption")}
						description={translateMessage("Encrypt library data at rest")}
						value={config.encryption_enabled}
						onChange={(encryption_enabled) => update({ encryption_enabled })}
					/>
				</SectionRows>
			</Section>

			<Section
				title={translateMessage("Adding content")}
				description={translateMessage("What Add to Library starts from. Each add can change these for itself; changing them here never moves an existing catalog.")}
			>
				<SectionRows>
					<SelectSettingItem
						label={translateMessage("Store catalog")}
						description={translateMessage("In the library keeps it under the Spacedrive data folder; on source writes it beside the files, in .spacedrive, so it travels with the drive.")}
						value={adding.placement}
						onChange={(placement) => update({ adding: { placement } })}
						options={[
							{ value: "in_library", get label(){return translateMessage("In library");} },
							{ value: "on_source", get label(){return translateMessage("On source");} },
						]}
					/>
					<ToggleSettingItem
						label={translateMessage("Keep an Offline Copy")}
						description={translateMessage("For an on-source catalog, keep a replica in the library so it answers while the drive is unplugged")}
						value={adding.keep_offline_copy}
						onChange={(keep_offline_copy) => update({ adding: { keep_offline_copy } })}
					/>
					<ToggleSettingItem
						label={translateMessage("Capture Everything")}
						description={translateMessage("Record system files, .git and dev directories instead of skipping them")}
						value={adding.unfiltered}
						onChange={(unfiltered) => update({ adding: { unfiltered } })}
					/>
					<ToggleSettingItem
						label={translateMessage("Identify Content")}
						description={translateMessage("Hash each file once a walk lands, for duplicates and integrity checks")}
						value={adding.identify_content}
						onChange={(identify_content) => update({ adding: { identify_content } })}
					/>
				</SectionRows>
			</Section>

			<Section
				title={translateMessage("Auto-Tracking")}
				description={translateMessage("Which volumes are added to this library on sight.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("System Volumes")}
						description={translateMessage("Automatically track system drives")}
						value={config.auto_track_system_volumes}
						onChange={(auto_track_system_volumes) =>
							update({ auto_track_system_volumes })
						}
					/>
					<ToggleSettingItem
						label={translateMessage("External Volumes")}
						description={translateMessage("Automatically track external drives when connected")}
						value={config.auto_track_external_volumes}
						onChange={(auto_track_external_volumes) =>
							update({ auto_track_external_volumes })
						}
					/>
				</SectionRows>
			</Section>
		</SettingsPageContent>
	);
}
