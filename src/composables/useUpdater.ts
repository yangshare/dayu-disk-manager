import { ref } from 'vue'
import { check, type DownloadEvent, type Update } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { message } from './dialog'

export type UpdatePhase = 'prompt' | 'downloading' | 'installing' | 'error'

export interface UpdateDialogState {
  phase: UpdatePhase
  /** 待安装的新版本号。 */
  version: string
  /** 当前已安装版本号，仅用于展示。 */
  currentVersion: string
  downloadedBytes: number
  totalBytes: number | null
  /** 0–100；总大小未知（如压缩传输）时为 null，界面显示不确定进度条。 */
  percent: number | null
  error: string
}

/** 更新弹窗状态；为 null 时弹窗不显示。 */
export const updateDialog = ref<UpdateDialogState | null>(null)

let pendingDecision: ((agreed: boolean) => void) | null = null
let activeUpdate: Update | null = null
let checking = false

function errorText(e: unknown): string {
  return String(e).replace(/^Error:\s*/, '')
}

/**
 * 检查并引导安装更新。
 * @param silent true=启动静默检查（无更新/失败都不打扰）；false=设置页手动触发（任何状态都给反馈）
 */
export async function checkForUpdates(silent: boolean): Promise<void> {
  if (checking || updateDialog.value) return
  checking = true
  try {
    let update: Update | null
    try {
      update = await check()
    } catch (e) {
      if (silent) return
      await message(`检查更新失败：${errorText(e)}`, { title: '检查更新失败', kind: 'error' })
      return
    }

    if (!update) {
      if (!silent) await message('当前已是最新版本。', { title: '检查更新', kind: 'success' })
      return
    }

    activeUpdate = update
    updateDialog.value = {
      phase: 'prompt',
      version: update.version,
      currentVersion: update.currentVersion ?? '',
      downloadedBytes: 0,
      totalBytes: null,
      percent: null,
      error: '',
    }
    const agreed = await new Promise<boolean>((resolve) => { pendingDecision = resolve })
    if (!agreed) {
      activeUpdate = null
      return
    }
    await startDownload(update)
  } finally {
    checking = false
  }
}

/** 用户点击「立即更新」：继续检查流程并开始下载安装。 */
export function acceptUpdate(): void {
  const resolve = pendingDecision
  if (!resolve) return
  pendingDecision = null
  resolve(true)
}

/** 关闭更新弹窗（确认阶段取消 / 失败阶段关闭）；下载与安装中不可关闭。 */
export function dismissUpdate(): void {
  const state = updateDialog.value
  if (!state) return
  if (state.phase === 'downloading' || state.phase === 'installing') return
  const resolve = pendingDecision
  pendingDecision = null
  updateDialog.value = null
  activeUpdate = null
  resolve?.(false)
}

/** 下载/安装失败后重试。 */
export function retryUpdate(): void {
  const update = activeUpdate
  if (!update || updateDialog.value?.phase !== 'error') return
  void startDownload(update)
}

async function startDownload(update: Update): Promise<void> {
  const state = updateDialog.value
  if (!state) return
  updateDialog.value = {
    ...state,
    phase: 'downloading',
    downloadedBytes: 0,
    totalBytes: null,
    percent: null,
    error: '',
  }
  try {
    await update.downloadAndInstall((event: DownloadEvent) => {
      const current = updateDialog.value
      if (!current) return
      if (event.event === 'Started') {
        current.totalBytes = event.data.contentLength ?? null
        current.downloadedBytes = 0
        current.percent = current.totalBytes ? 0 : null
      } else if (event.event === 'Progress') {
        current.downloadedBytes += event.data.chunkLength
        current.percent = current.totalBytes && current.totalBytes > 0
          ? Math.min(100, Math.round((current.downloadedBytes / current.totalBytes) * 100))
          : null
      } else if (event.event === 'Finished') {
        current.phase = 'installing'
        current.percent = 100
      }
    })
  } catch (e) {
    const current = updateDialog.value
    if (current) {
      current.phase = 'error'
      current.error = errorText(e)
    }
    return
  }
  updateDialog.value = null
  activeUpdate = null
  try {
    await relaunch()
  } catch (e) {
    updateDialog.value = {
      phase: 'error',
      version: update.version,
      currentVersion: update.currentVersion ?? '',
      downloadedBytes: 0,
      totalBytes: null,
      percent: null,
      error: `更新已安装，重启应用时出错：${errorText(e)}`,
    }
  }
}
