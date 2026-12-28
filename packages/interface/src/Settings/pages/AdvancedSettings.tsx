import {t as translateMessage} from "../../i18n";
import {
	Section,
	SectionRows,
	SelectSettingItem,
	SettingsNote,
	SettingsPageContent,
	SettingsSkeleton,
	ToggleSettingItem,
} from "../Layout";
import { useAppConfig } from "../useConfig";

const LOG_LEVELS = [
	{ value: "trace", get label(){return translateMessage("Trace");} },
	{ value: "debug", get label(){return translateMessage("Debug");} },
	{ value: "info", get label(){return translateMessage("Info");} },
	{ value: "warn", get label(){return translateMessage("Warn");} },
	{ value: "error", get label(){return translateMessage("Error");} },
];

export function AdvancedSettings() {
	const { config, isLoading, update } = useAppConfig();

	if (isLoading || !config) return <SettingsSkeleton />;

	return (
		<SettingsPageContent>
			<Section
				title={translateMessage("Diagnostics")}
				description={translateMessage("Expert options. Incorrect configuration may affect performance.")}
			>
				<SectionRows>
					<SelectSettingItem
						label={translateMessage("Daemon Log Level")}
						description={translateMessage("Set the verbosity of daemon logs")}
						value={config.log_level}
						onChange={(log_level) => update({ log_level })}
						options={LOG_LEVELS}
					/>
				</SectionRows>
			</Section>

			<Section
				title={translateMessage("Job Logging")}
				description={translateMessage("Detailed records of background jobs.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("Enable Job Logging")}
						description={translateMessage("Write detailed logs for background jobs")}
						value={config.job_logging.enabled}
						onChange={(job_logging_enabled) => update({ job_logging_enabled })}
					/>
					<ToggleSettingItem
						label={translateMessage("Include Debug Logs")}
						description={translateMessage("Include verbose debug information in job logs")}
						value={config.job_logging.include_debug}
						disabled={!config.job_logging.enabled}
						onChange={(job_logging_include_debug) =>
							update({ job_logging_include_debug })
						}
					/>
				</SectionRows>
				<SettingsNote>
					Job logs are stored in the library's logs directory. Enabling debug
					logs will significantly increase log file sizes.
				</SettingsNote>
			</Section>
		</SettingsPageContent>
	);
}
