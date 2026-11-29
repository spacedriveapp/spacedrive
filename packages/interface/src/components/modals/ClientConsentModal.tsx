import { useEffect, useRef, useState } from "react";
import { useForm } from "react-hook-form";
import { ShieldCheck } from "@phosphor-icons/react";
import {
	Button,
	Dialog,
	dialogManager,
	useDialog,
	type UseDialogProps,
} from "@spacedrive/primitives";
import type { Prompt, PromptRoot, RootMode, Verdict } from "@sd/ts-client";
import {
	useLibraryMutation,
	useLibraryQuery,
	useSpacedriveClient,
} from "../../contexts/SpacedriveContext";
import { useClientEvents, useInvalidateClients } from "../../hooks/useClientEvents";

export function rootModeLabel(mode: RootMode) {
	return mode === "read_write" ? "Read and write" : "Read only";
}

function message(error: unknown) {
	return error instanceof Error ? error.message : String(error);
}

interface ClientConsentDialogProps extends UseDialogProps {
	promptId: string;
	clientName: string;
	roots: PromptRoot[];
}

/**
 * Opens a consent dialog for each prompt a registered client raises in the
 * open library. The daemon replays recent events on subscribe, so a prompt
 * opens at most once per window and the dialog closes itself when the prompt
 * is no longer pending.
 */
export function ClientConsentWatcher() {
	const client = useSpacedriveClient();
	const invalidate = useInvalidateClients();
	const opened = useRef(new Set<string>());

	useClientEvents((event) => {
		invalidate();
		if (typeof event !== "object" || !("ClientConsentRequested" in event)) {
			return;
		}
		const request = event.ClientConsentRequested;
		if (request.library_id !== client.getCurrentLibraryId()) return;
		if (opened.current.has(request.prompt_id)) return;
		opened.current.add(request.prompt_id);
		dialogManager.create((props: UseDialogProps) => (
			<ClientConsentDialog
				{...props}
				promptId={request.prompt_id}
				clientName={request.client_name}
				roots={request.roots}
			/>
		));
	});

	return null;
}

function ClientConsentDialog(props: ClientConsentDialogProps) {
	const dialog = useDialog(props);
	const form = useForm();
	const invalidate = useInvalidateClients();
	const [decided, setDecided] = useState<Prompt | null>(null);
	const [failure, setFailure] = useState<string | null>(null);
	const query = useLibraryQuery({
		type: "clients.prompts.get",
		input: { prompt_id: props.promptId },
	});
	const decide = useLibraryMutation("clients.prompts.decide", {
		onSuccess: (prompt) => {
			setDecided(prompt);
			invalidate();
		},
	});

	const prompt = decided ?? query.data;
	const roots = prompt?.roots ?? props.roots;
	const settled = prompt !== undefined && prompt.state !== "pending";
	const close = () => dialogManager.setState(props.id, { open: false });

	useEffect(() => {
		if (settled) close();
	}, [settled]);

	const answer = async (path: string, verdict: Verdict) => {
		setFailure(null);
		try {
			await decide.mutateAsync({
				prompt_id: props.promptId,
				roots: [{ path, verdict }],
			});
		} catch (error) {
			setFailure(message(error));
		}
	};

	return (
		<Dialog
			dialog={dialog}
			form={form}
			title={`${prompt?.client_name ?? props.clientName} wants access`}
			icon={<ShieldCheck size={20} weight="bold" />}
			closeLabel="Decide later"
			onCancelled={close}
			formClassName="!min-w-[520px] !max-w-[520px]"
		>
			<div className="space-y-4 py-1">
				<div className="text-sm text-ink-dull">
					The registered client{" "}
					<span className="font-medium text-ink">
						{prompt?.client_name ?? props.clientName}
					</span>{" "}
					asked to use these folders. Approve or deny each one. You will be
					asked again for anything not approved here.
				</div>
				<div className="divide-y divide-app-line overflow-hidden rounded-lg border border-app-line bg-app-box">
					{roots.map((root) => (
						<div
							key={root.path}
							className="flex items-center justify-between gap-3 px-3 py-2.5"
						>
							<div className="min-w-0 flex-1">
								<div
									className="truncate font-mono text-xs text-ink"
									title={root.path}
								>
									{root.path}
								</div>
								<div className="text-tiny text-ink-faint">
									{rootModeLabel(root.mode)}
									{" · "}
									{root.cloud ? "Cloud backup requested" : "No Cloud backup"}
								</div>
							</div>
							<div className="flex shrink-0 items-center gap-1.5">
								{root.verdict && (
									<span className="text-tiny text-ink-dull">
										{root.verdict === "approved" ? "Approved" : "Denied"}
									</span>
								)}
								<Button
									type="button"
									variant="accent"
									size="sm"
									disabled={decide.isPending || root.verdict === "approved"}
									onClick={() => answer(root.path, "approved")}
								>
									Approve
								</Button>
								<Button
									type="button"
									variant="gray"
									size="sm"
									disabled={decide.isPending || root.verdict === "denied"}
									onClick={() => answer(root.path, "denied")}
								>
									Deny
								</Button>
							</div>
						</div>
					))}
				</div>
				{failure && <div className="text-xs text-red-500">{failure}</div>}
			</div>
		</Dialog>
	);
}
