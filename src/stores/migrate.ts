import { defineStore } from 'pinia'
import { ref } from 'vue'
import { ipc } from '../ipc/invoke'
import { onProgress, onVssDegraded } from '../ipc/events'
import type { PrecheckReport, ProgressEvent } from '../ipc/types'
import { logger } from '../ipc/log'

export const useMigrateStore = defineStore('migrate', () => {
  const report = ref<PrecheckReport | null>(null)
  const prechecking = ref(false)
  const error = ref<string | null>(null)
  const running = ref(false)
  const cancelling = ref(false)
  const progress = ref<ProgressEvent | null>(null)
  const result = ref<{ ok: boolean; message: string } | null>(null)
  // VSS 开关：Windows 上 precheck.vssAvailable 恒为 true（快照由隐藏 helper 创建），
  // 默认勾选；非 Windows 预览为 false 时锁定为 false。
  const enableVss = ref(false)
  // 本次迁移是否因 UAC 被取消/已拒绝授权而降级为普通模式，用于结果文案拼接。
  const vssNotice = ref<string | null>(null)
  const lastDegradedInRun = ref(false)
  let unlisten: (() => void) | null = null
  let unlistenVss: (() => void) | null = null
  let activeTaskId: string | null = null

  async function precheck(src: string) {
    prechecking.value = true
    error.value = null
    report.value = null
    // A new source directory starts a distinct migration flow.
    progress.value = null
    result.value = null
    vssNotice.value = null
    lastDegradedInRun.value = false
    try {
      report.value = await ipc.precheckMigrate(src)
      enableVss.value = report.value.vssAvailable
    }
    catch (e) {
      logger.error(`迁移预检失败: ${String(e)}`)
      error.value = String(e)
    }
    finally { prechecking.value = false }
  }

  async function initListener(taskId: string) {
    unlisten?.()
    unlistenVss?.()
    unlisten = null
    unlistenVss = null
    activeTaskId = taskId
    unlisten = await onProgress((event) => {
      if (event.taskId === activeTaskId) progress.value = event
    })
    unlistenVss = await onVssDegraded((event) => {
      // 迟到事件不污染下一次预检/迁移界面
      if (!running.value) return
      lastDegradedInRun.value = true
      enableVss.value = false
      vssNotice.value = event.reason
    })
  }

  async function run(migrationId: string, src: string, presetId: string | null) {
    if (running.value) return
    running.value = true
    cancelling.value = false
    progress.value = null
    result.value = null
    vssNotice.value = null
    lastDegradedInRun.value = false
    try {
      await initListener(`task-${migrationId}`)
      const migration = await ipc.startMigrate(migrationId, src, presetId, enableVss.value)
      const suffix = lastDegradedInRun.value ? '（本次未使用 VSS 快照）' : ''
      result.value = migration.status === 'old_pending_delete'
        ? { ok: true, message: `迁移完成；旧目录未移入回收站，已保留等待清理。${suffix}` }
        : { ok: true, message: `迁移完成${suffix}` }
    } catch (e) {
      logger.error(`迁移失败: ${String(e)}`)
      result.value = { ok: false, message: String(e) }
    } finally {
      running.value = false
      cancelling.value = false
    }
  }

  async function cancel() {
    if (!running.value || cancelling.value) return
    cancelling.value = true
    try { await ipc.cancelMigrate() }
    catch (e) {
      logger.warn(`取消迁移失败: ${String(e)}`)
      result.value = { ok: false, message: String(e) }
      cancelling.value = false
    }
  }

  function cleanup() {
    activeTaskId = null
    unlisten?.()
    unlisten = null
    unlistenVss?.()
    unlistenVss = null
  }
  return { report, prechecking, error, running, cancelling, progress, result, enableVss, vssNotice, precheck, run, cancel, cleanup }
})
