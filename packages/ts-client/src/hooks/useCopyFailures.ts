import type { CopyFileEntry } from "../generated/types";
import type { ExtendedJobListItem } from "./useJobs";
import { useLibraryQuery } from "./useQuery";

/**
 * The sources a finished copy or move could not take in full. Such a job still
 * ends as completed, and the job list does not say that some of it failed.
 */
export function useCopyFailures(job: ExtendedJobListItem): CopyFileEntry[] {
	const finished = job.name === "file_copy" && job.status === "completed";
	const { data } = useLibraryQuery(
		{ type: "jobs.get_copy_metadata", input: { job_id: job.id } },
		{
			enabled: finished,
			// What was cached while the job ran does not have its result.
			staleTime: 0,
			refetchOnWindowFocus: false,
		},
	);
	if (!finished) return [];
	return (data?.metadata?.files ?? []).filter((file) => file.status === "failed");
}
