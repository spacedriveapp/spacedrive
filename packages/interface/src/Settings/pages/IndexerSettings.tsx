import {t as translateMessage} from "../../i18n";
import {
	Section,
	SectionRows,
	SettingsEmptyState,
	SettingsPageContent,
	SettingsSkeleton,
	ToggleSettingItem,
} from "../Layout";
import { useLibraryConfig } from "../useConfig";

export function IndexerSettings() {
	const { libraryId, config, isLoading, update } = useLibraryConfig();

	if (!libraryId) {
		return (
			<SettingsPageContent>
				<Section
					title={translateMessage("Indexer")}
					description={translateMessage("Configure what files are indexed in your library.")}
				>
					<SettingsEmptyState
						title={translateMessage("No library selected")}
						description={translateMessage("Open or create a library to configure its indexer.")}
					/>
				</Section>
			</SettingsPageContent>
		);
	}

	if (isLoading || !config) return <SettingsSkeleton />;

	const indexer = config.indexer;

	return (
		<SettingsPageContent>
			<Section
				title={translateMessage("Exclusions")}
				description={translateMessage("Paths the indexer walks past without recording.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("Skip System Files")}
						description={translateMessage("Ignore OS system files and directories")}
						value={indexer.no_system_files}
						onChange={(no_system_files) => update({ no_system_files })}
					/>
					<ToggleSettingItem
						label={translateMessage("Skip Git Repositories")}
						description={translateMessage("Ignore .git directories")}
						value={indexer.no_git}
						onChange={(no_git) => update({ no_git })}
					/>
					<ToggleSettingItem
						label={translateMessage("Skip Dev Directories")}
						description={translateMessage("Ignore node_modules, vendor, target, etc.")}
						value={indexer.no_dev_dirs}
						onChange={(no_dev_dirs) => update({ no_dev_dirs })}
					/>
					<ToggleSettingItem
						label={translateMessage("Skip Hidden Files")}
						description={translateMessage("Ignore files starting with a dot")}
						value={indexer.no_hidden}
						onChange={(no_hidden) => update({ no_hidden })}
					/>
				</SectionRows>
			</Section>

			<Section
				title={translateMessage("Filters")}
				description={translateMessage("Narrow what gets indexed within the paths above.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("Respect .gitignore")}
						description={translateMessage("Honor .gitignore files when indexing")}
						value={indexer.gitignore}
						onChange={(gitignore) => update({ gitignore })}
					/>
					<ToggleSettingItem
						label={translateMessage("Only Index Images")}
						description={translateMessage("Only index image files (photos, graphics)")}
						value={indexer.only_images}
						onChange={(only_images) => update({ only_images })}
					/>
				</SectionRows>
			</Section>
		</SettingsPageContent>
	);
}
