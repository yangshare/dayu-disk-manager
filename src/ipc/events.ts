import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  ProgressEvent, ScanInvalidatedEvent, ScanPatchedEvent, ScanProgressEvent, VssDegradedEvent,
} from './types'

export async function onProgress(cb: (event: ProgressEvent) => void): Promise<UnlistenFn> {
  return listen<ProgressEvent>('dayu://progress', (event) => cb(event.payload))
}

export async function onScanProgress(cb: (event: ScanProgressEvent) => void): Promise<UnlistenFn> {
  return listen<ScanProgressEvent>('dayu://scan-progress', (event) => cb(event.payload))
}

export async function onScanInvalidated(
  cb: (event: ScanInvalidatedEvent) => void,
): Promise<UnlistenFn> {
  return listen<ScanInvalidatedEvent>('dayu://scan-invalidated', (event) => cb(event.payload))
}

export async function onScanPatched(
  cb: (event: ScanPatchedEvent) => void,
): Promise<UnlistenFn> {
  return listen<ScanPatchedEvent>('dayu://scan-patched', (event) => cb(event.payload))
}

export async function onVssDegraded(
  cb: (event: VssDegradedEvent) => void,
): Promise<UnlistenFn> {
  return listen<VssDegradedEvent>('dayu://vss-degraded', (event) => cb(event.payload))
}
