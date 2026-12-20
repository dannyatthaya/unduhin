// The TeraBox half of New download: list a share's files through the browser
// extension, track which ones are picked, and add them.

import { ref, type Ref } from "vue";

import {
  api,
  type AddedShareFiles,
  type ShareFailureReason,
  type ShareFile,
} from "@/types/tauri-bindings";

export interface ShareAddOptions {
  readonly outputDir: string | null;
  readonly categoryId: number | null;
  readonly segments: number | null;
}

export function useShareFiles(url: Ref<string>) {
  const files = ref<ShareFile[] | null>(null);
  const selected = ref<Set<number>>(new Set());
  const loading = ref(false);
  const failure = ref<ShareFailureReason | null>(null);
  let listingId = "";
  /** Guards against the answer for an earlier link. */
  let latestRequest = 0;

  function reset(): void {
    latestRequest += 1;
    files.value = null;
    selected.value = new Set();
    loading.value = false;
    failure.value = null;
    listingId = "";
  }

  async function fetchFiles(): Promise<void> {
    reset();
    const request = latestRequest;
    loading.value = true;
    try {
      const result = await api.listShare(url.value.trim());
      if (request !== latestRequest) return;
      if (result.outcome === "failed") {
        failure.value = result.reason;
        return;
      }
      listingId = result.listing_id;
      files.value = result.files;
      selected.value = new Set(result.files.map((f) => f.index));
    } catch {
      if (request === latestRequest) failure.value = "failed";
    } finally {
      if (request === latestRequest) loading.value = false;
    }
  }

  function add(options: ShareAddOptions): Promise<AddedShareFiles> {
    const indices = [...selected.value].sort((a, b) => a - b);
    return api.addShareDownloads(listingId, indices, options);
  }

  return { files, selected, loading, failure, reset, fetchFiles, add };
}
