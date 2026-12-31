import {t as translateMessage} from "../../i18n";
import {
	Section,
	SectionRows,
	SettingsNote,
	SettingsPageContent,
	SettingsSkeleton,
	ToggleSettingItem,
} from "../Layout";
import { useCoreMutation, useCoreQuery } from "../../contexts/SpacedriveContext";
import { useAppConfig } from "../useConfig";

export function PrivacySettings() {
	const { config, isLoading, update } = useAppConfig();

	if (isLoading || !config) return <SettingsSkeleton />;

	return (
		<SettingsPageContent>
			<Section
				title={translateMessage("Telemetry")}
				description={translateMessage("Control what Spacedrive shares about how it is used.")}
			>
				<SectionRows>
					<ToggleSettingItem
						label={translateMessage("Anonymous Usage Data")}
						description={translateMessage("Help improve Spacedrive by sharing anonymous usage data")}
						value={config.telemetry_enabled}
						onChange={(telemetry_enabled) => update({ telemetry_enabled })}
					/>
				</SectionRows>
				<SettingsNote>
					We collect anonymous usage statistics to understand how Spacedrive is
					used and to prioritize features. No personal data or file contents are
					ever collected.{" "}
					<a
						href="https://spacedrive.com/privacy"
						target="_blank"
						rel="noopener noreferrer"
						className="text-accent hover:underline"
					>
						{translateMessage("Read our Privacy Policy")}</a>
				</SettingsNote>
			</Section>
			<PeerAgentWrites />
		</SettingsPageContent>
	);
}

/**
 * Paired devices can run this device's operations, but not write through an
 * agent grant unless the owner opts each one in here. Minting grants stays
 * closed to every paired device.
 */
function PeerAgentWrites() {
	const devices = useCoreQuery({
		type: "network.devices.list",
		input: { connectedOnly: false },
	});
	const setAgentWrites = useCoreMutation("network.device.agent_writes", {
		onSuccess: () => {
			devices.refetch();
		},
	});

	const paired = devices.data?.devices ?? [];

	return (
		<Section
			title="Paired Device Agent Writes"
			description="Let a paired device write files here through an agent grant minted on this device."
		>
			{paired.length > 0 && (
				<SectionRows>
					{paired.map((device) => (
						<ToggleSettingItem
							key={device.id}
							label={device.name}
							description={
								device.allowRemoteAgentWrites
									? "Can write with a grant from this device"
									: "Cannot write through agent grants here"
							}
							value={device.allowRemoteAgentWrites}
							disabled={setAgentWrites.isPending}
							onChange={(allow) =>
								setAgentWrites.mutate({ device_id: device.id, allow })
							}
						/>
					))}
				</SectionRows>
			)}
			<SettingsNote>
				{paired.length === 0 ? "No paired devices. " : ""}
				This covers agent grant writes only. Pairing still lets a device copy,
				move and delete files here. A paired device can never create, extend or
				revoke a grant on this device, and the grant audit records each write
				it makes with its device id.
			</SettingsNote>
		</Section>
	);
}
