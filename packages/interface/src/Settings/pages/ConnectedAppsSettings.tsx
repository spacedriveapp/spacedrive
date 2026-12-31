import {t as translateMessage} from "../../i18n";
import { useState } from "react";
import { useForm } from "react-hook-form";
import { Trash } from "@phosphor-icons/react";
import {
	Button,
	Dialog,
	dialogManager,
	useDialog,
	type UseDialogProps,
} from "@spacedrive/primitives";
import type { ClientInfo, Prompt, Verdict } from "@sd/ts-client";
import {
	Section,
	SectionCard,
	SectionRows,
	SettingsNote,
	SettingsPageContent,
	SettingsSkeleton,
	ToggleSettingItem,
} from "../Layout";
import {
	useLibraryMutation,
	useLibraryQuery,
} from "../../contexts/SpacedriveContext";
import { rootModeLabel } from "../../components/modals/ClientConsentModal";
import {
	useClientEvents,
	useInvalidateClients,
} from "../../hooks/useClientEvents";
import { useAppConfig } from "../useConfig";

function formatDate(value: string) {
	const date = new Date(value);
	return Number.isNaN(date.getTime())
		? value
		: date.toLocaleString(undefined, {
				year: "numeric",
				month: "short",
				day: "numeric",
				hour: "numeric",
				minute: "2-digit",
			});
}

function message(error: unknown) {
	return error instanceof Error ? error.message : String(error);
}

export function ConnectedAppsSettings() {
	const { config, isLoading, isSaving, update } = useAppConfig();

	if (isLoading || !config) return <SettingsSkeleton />;

	const enabled = config.agent_bindings_enabled;

	return (
		<SettingsPageContent>
			<Section
				title="Registered Clients"
				description="Agents and tools that hold their own credential for this device."
			>
				<SectionRows>
					<ToggleSettingItem
						label="Registered clients"
						description="Let registered clients connect with their own credential"
						value={enabled}
						disabled={isSaving}
						onChange={(agent_bindings_enabled) =>
							update({ agent_bindings_enabled })
						}
					/>
				</SectionRows>
				{!enabled && (
					<SettingsNote>
						Registered clients are off. Existing credentials are refused until
						you turn this on.
					</SettingsNote>
				)}
			</Section>
			{enabled && <ClientsPanel />}
		</SettingsPageContent>
	);
}

/**
 * Mounted only while the feature is on, since every clients op answers
 * unavailable when it is off.
 */
function ClientsPanel() {
	const clients = useLibraryQuery({ type: "clients.list", input: {} });
	const prompts = useLibraryQuery({ type: "clients.prompts.list", input: {} });
	const invalidate = useInvalidateClients();

	useClientEvents(() => invalidate());

	return (
		<>
			<PendingPrompts
				prompts={prompts.data?.prompts ?? []}
				error={prompts.error}
			/>
			<Section
				title="Clients"
				description="Each client sees only the folders you approved for it."
			>
				{clients.isLoading ? (
					<SettingsNote>Loading clients...</SettingsNote>
				) : clients.error ? (
					<SettingsNote>{message(clients.error)}</SettingsNote>
				) : (clients.data?.clients ?? []).length === 0 ? (
					<SettingsNote>No registered clients.</SettingsNote>
				) : (
					<div className="space-y-3">
						{(clients.data?.clients ?? []).map((client) => (
							<ClientCard key={client.id} client={client} />
						))}
					</div>
				)}
				<SettingsNote>
					Clients register from a terminal with{" "}
					<code className="font-mono text-ink-dull">sd client add &lt;name&gt;</code>
					. The command prints the credential once.
				</SettingsNote>
			</Section>
		</>
	);
}

function PendingPrompts({
	prompts,
	error,
}: {
	prompts: Prompt[];
	error: Error | null;
}) {
	const invalidate = useInvalidateClients();
	const [failure, setFailure] = useState<string | null>(null);
	const decide = useLibraryMutation("clients.prompts.decide", {
		onSuccess: () => invalidate(),
	});

	const answer = async (prompt: Prompt, path: string, verdict: Verdict) => {
		setFailure(null);
		try {
			await decide.mutateAsync({
				prompt_id: prompt.id,
				roots: [{ path, verdict }],
			});
		} catch (e) {
			setFailure(message(e));
		}
	};

	return (
		<Section
			title="Waiting on You"
			description="Folders a client asked for. Nothing is shared until you approve it."
		>
			{error ? (
				<SettingsNote>{message(error)}</SettingsNote>
			) : prompts.length === 0 ? (
				<SettingsNote>No requests are waiting.</SettingsNote>
			) : (
				<div className="space-y-3">
					{prompts.map((prompt) => (
						<SectionCard key={prompt.id}>
							<div className="px-4 py-3">
								<p className="text-sm text-ink">{prompt.client_name}</p>
								<p className="text-tiny text-ink-faint">
									Asked {formatDate(prompt.created_at)}, expires{" "}
									{formatDate(prompt.expires_at)}
								</p>
							</div>
							<div className="divide-y divide-app-line border-t border-app-line">
								{prompt.roots.map((root) => (
									<div
										key={root.path}
										className="flex items-center justify-between gap-3 px-4 py-2.5"
									>
										<div className="min-w-0 flex-1">
											<p
												className="truncate font-mono text-xs text-ink"
												title={root.path}
											>
												{root.path}
											</p>
											<p className="text-tiny text-ink-faint">
												{rootModeLabel(root.mode)}
												{" · "}
												{root.cloud
													? "Cloud backup requested"
													: "No Cloud backup"}
												{root.verdict &&
													` · ${root.verdict === "approved" ? "Approved" : "Denied"}`}
											</p>
										</div>
										<div className="flex shrink-0 items-center gap-1.5">
											<Button
												variant="accent"
												size="sm"
												disabled={
													decide.isPending || root.verdict != null
												}
												onClick={() => answer(prompt, root.path, "approved")}
											>
												Approve
											</Button>
											<Button
												variant="gray"
												size="sm"
												disabled={decide.isPending || root.verdict != null}
												onClick={() => answer(prompt, root.path, "denied")}
											>
												Deny
											</Button>
										</div>
									</div>
								))}
							</div>
						</SectionCard>
					))}
				</div>
			)}
			{failure && <SettingsNote>{failure}</SettingsNote>}
		</Section>
	);
}

function ClientCard({ client }: { client: ClientInfo }) {
	const invalidate = useInvalidateClients();
	const [failure, setFailure] = useState<string | null>(null);
	const revokeRoot = useLibraryMutation("clients.roots.revoke", {
		onSuccess: () => invalidate(),
	});
	const revoked = client.revoked_at !== null;

	const withdraw = async (path: string) => {
		setFailure(null);
		try {
			await revokeRoot.mutateAsync({ client_id: client.id, path });
		} catch (e) {
			setFailure(message(e));
		}
	};

	const details = [
		client.harness ?? "Unknown harness",
		`Registered ${formatDate(client.created_at)}`,
		client.last_seen_at
			? `Last seen ${formatDate(client.last_seen_at)}`
			: "Never seen",
	].join(" · ");

	return (
		<SectionCard>
			<div className="flex items-center justify-between gap-4 px-4 py-3.5">
				<div className="flex min-w-0 flex-1 flex-col gap-0.5">
					<p className="flex items-center gap-2 text-sm text-ink">
						<span className="truncate">{client.name}</span>
						<span
							className={
								revoked
									? "rounded bg-app-input px-1.5 text-tiny text-ink-faint"
									: "rounded bg-accent/15 px-1.5 text-tiny text-accent"
							}
						>
							{revoked ? "Revoked" : "Active"}
						</span>
					</p>
					<p className="text-tiny leading-snug text-ink-faint">{details}</p>
					{client.revoked_at && (
						<p className="text-tiny leading-snug text-ink-faint">
							Revoked {formatDate(client.revoked_at)}
						</p>
					)}
				</div>
				{!revoked && (
					<Button
						variant="gray"
						size="sm"
						onClick={() => openRevokeClientDialog(client)}
					>
						Revoke client
					</Button>
				)}
			</div>
			<div className="divide-y divide-app-line border-t border-app-line">
				{client.roots.length === 0 ? (
					<p className="px-4 py-2.5 text-tiny text-ink-faint">
						No approved folders.
					</p>
				) : (
					client.roots.map((root) => (
						<div
							key={root.path}
							className="flex items-center justify-between gap-3 px-4 py-2.5"
						>
							<div className="min-w-0 flex-1">
								<p
									className="truncate font-mono text-xs text-ink"
									title={root.path}
								>
									{root.path}
								</p>
								<p className="text-tiny text-ink-faint">
									{rootModeLabel(root.max_mode)}
									{" · "}
									{root.allow_cloud ? "Cloud: yes" : "Cloud: no"}
								</p>
							</div>
							{!revoked && (
								<Button
									variant="gray"
									size="sm"
									disabled={revokeRoot.isPending}
									onClick={() => withdraw(root.path)}
								>
									{translateMessage("Revoke")}</Button>
							)}
						</div>
					))
				)}
				<p className="px-4 py-2.5 text-tiny text-ink-faint">No bindings yet.</p>
			</div>
			{failure && (
				<p className="border-t border-app-line px-4 py-2.5 text-tiny text-red-500">
					{failure}
				</p>
			)}
		</SectionCard>
	);
}

interface RevokeClientDialogProps extends UseDialogProps {
	client: ClientInfo;
}

function openRevokeClientDialog(client: ClientInfo) {
	dialogManager.create((props: UseDialogProps) => (
		<RevokeClientDialog {...props} client={client} />
	));
}

function RevokeClientDialog(props: RevokeClientDialogProps) {
	const dialog = useDialog(props);
	const form = useForm();
	const invalidate = useInvalidateClients();
	const [failure, setFailure] = useState<string | null>(null);
	const revoke = useLibraryMutation("clients.revoke", {
		onSuccess: () => invalidate(),
	});
	const close = () => dialogManager.setState(props.id, { open: false });

	const submit = async () => {
		setFailure(null);
		try {
			await revoke.mutateAsync({ id: props.client.id });
			close();
		} catch (e) {
			setFailure(message(e));
		}
	};

	return (
		<Dialog
			dialog={dialog}
			form={form}
			title={`Revoke ${props.client.name}`}
			icon={<Trash size={20} weight="bold" />}
			ctaLabel="Revoke client"
			ctaDanger
			submitDisabled={revoke.isPending}
			loading={revoke.isPending}
			onSubmit={form.handleSubmit(submit)}
			onCancelled={close}
		>
			<div className="space-y-3 py-1">
				<div className="text-sm text-ink-dull">
					The credential for {props.client.name} stops working at once, and
					every folder you approved for it is withdrawn. To use it again, you
					register it again with a new credential.
				</div>
				{failure && <div className="text-xs text-red-500">{failure}</div>}
			</div>
		</Dialog>
	);
}
