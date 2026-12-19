import { Channel, invoke } from '@tauri-apps/api/core';
import { check } from '@tauri-apps/plugin-updater';
import { relaunch } from '@tauri-apps/plugin-process';

export interface UpdateHandle {
  version: string;
  notes: string;
  /** When it was published, if the manifest says. */
  date: string | null;
  /** Downloads and installs it, reporting download progress from 0 to 1. */
  install(onProgress: (fraction: number) => void): Promise<void>;
}

/** The newer release, if there is one. */
export async function checkForUpdate(): Promise<UpdateHandle | null> {
  const update = await check();
  if (!update) return null;
  return {
    version: update.version,
    notes: update.body ?? '',
    date: update.date ?? null,
    async install(onProgress) {
      // An rpm is installed by Greenhouse itself, which then answers true.
      const progress = new Channel<number>(onProgress);
      if (await invoke<boolean>('install_rpm_update', { onProgress: progress })) return;

      let total = 0;
      let got = 0;
      await update.downloadAndInstall((event) => {
        if (event.event === 'Started') {
          total = event.data.contentLength ?? 0;
        } else if (event.event === 'Progress') {
          got += event.data.chunkLength;
          if (total > 0) onProgress(Math.min(1, got / total));
        } else if (event.event === 'Finished') {
          onProgress(1);
        }
      });
    }
  };
}

export { relaunch };
