import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { ipc } from '../ipc/invoke'
import { onProgress, onVssDegraded } from '../ipc/events'
import type { DriveSpace, PrecheckReport, ProgressEvent } from '../ipc/types'
import { humanizeError } from '../ipc/humanize'
import { setAutoRescanBlocked, useScanStore } from './scan'

export type HomePhase = 'idle' | 'scanning' | 'review' | 'migrating' | 'done'
export type HomeItemStatus = 'pending' | 'running' | 'ok' | 'restored' | 'failed' | 'cancelled'

export interface HomeItem {
  path: string
  presetId: string | null
  name: string
  sizeBytes: number
  hint: string
  checked: boolean
  status: HomeItemStatus
  note: string | null
  reason: string | null
  migrationId: string | null
}

export function hintForCategory(category: string | undefined): string {
  switch (category) {
    case 'communication':
      return '搬走后聊天记录照常能看'
    case 'dev_cache':
      return '只是缓存，搬走不影响使用'
    case 'ide':
      return '搬走后设置和配置照常生效'
    default:
      return '搬走后程序照常使用'
  }
}

export const useHomeStore = defineStore('home', () => {
  const phase = ref<HomePhase>('idle')
  const drives = ref<DriveSpace[]>([])
  const selectedDrive = ref<string | null>(null)
  const items = ref<HomeItem[]>([])
  const currentPath = ref<string | null>(null)
  const progress = ref<ProgressEvent | null>(null)
  const cancelling = ref(false)
  const freedBytes = ref(0)
  const cFreeBytes = ref<number | null>(null)
  const cFreeBefore = ref<number | null>(null)
  const cTotalBytes = ref<number | null>(null)
  const vssDegraded = ref(false)
  const needsRecovery = ref(false)
  const undoing = ref(false)
  const undoFailures = ref<string[]>([])
  const error = ref<string | null>(null)
  const driveError = ref<string | null>(null)
  const statusMessage = ref<string | null>(null)
  const currentIndex = ref(0)
  const runTotal = ref(0)
  let scanRunId = 0
  let driveRequestSeq = 0

  const targetCandidates = computed(() =>
    drives.value.filter((d) => d.isFixed && d.isNtfs && !d.isSystem && d.freeBytes > 0))
  const selectedTarget = computed<DriveSpace | null>(() =>
    targetCandidates.value.find((d) => d.letter === selectedDrive.value) ?? null)
  const checkedItems = computed(() => items.value.filter((i) => i.checked))
  const checkedTotalBytes = computed(() =>
    checkedItems.value.reduce((sum, i) => sum + i.sizeBytes, 0))
  const migrating = computed(() => phase.value === 'migrating')

  function applyDriveBasics(list: DriveSpace[]) {
    drives.value = list
    const system = list.find((d) => d.isSystem) ?? list.find((d) => d.letter === 'C')
    cFreeBytes.value = system ? system.freeBytes : null
    cTotalBytes.value = system ? system.totalBytes : null
  }

  function pickLargestFreeCandidate(): string | null {
    const byFree = [...targetCandidates.value].sort((a, b) => b.freeBytes - a.freeBytes)[0]
    return byFree?.letter ?? null
  }

  async function loadDrives() {
    const seq = ++driveRequestSeq
    let list: DriveSpace[]
    try {
      list = await ipc.listDrives()
    } catch (e) {
      if (seq === driveRequestSeq) {
        drives.value = []
        cFreeBytes.value = null
        cTotalBytes.value = null
        selectedDrive.value = null
        driveError.value = humanizeError(e)
      }
      return
    }
    if (seq !== driveRequestSeq) return
    applyDriveBasics(list)
    try {
      const cfg = await ipc.getConfig()
      if (seq !== driveRequestSeq) return
      driveError.value = null
      const candidates = targetCandidates.value
      const repo = cfg.repository.trim()
      const repoLetter = /^[A-Za-z]:/.test(repo) ? repo[0]!.toUpperCase() : null
      const byRepo = candidates.find((d) => d.letter === repoLetter)
      selectedDrive.value = byRepo?.letter ?? pickLargestFreeCandidate()
    } catch (e) {
      if (seq !== driveRequestSeq) return
      driveError.value = humanizeError(e)
      const stillValid = targetCandidates.value.some((d) => d.letter === selectedDrive.value)
      if (!stillValid) selectedDrive.value = pickLargestFreeCandidate()
    }
  }

  async function selectDrive(letter: string) {
    if (!targetCandidates.value.some((d) => d.letter === letter)) return
    driveRequestSeq += 1
    const previous = selectedDrive.value
    selectedDrive.value = letter
    error.value = null
    try {
      const cfg = await ipc.getConfig()
      await ipc.saveConfig({ ...cfg, repository: `${letter}:/Migrated` })
    } catch (e) {
      selectedDrive.value = previous
      error.value = humanizeError(e)
    }
  }

  async function startScan() {
    if (phase.value === 'scanning' || phase.value === 'migrating') return
    const runId = ++scanRunId
    const isCurrent = () => runId === scanRunId && phase.value === 'scanning'
    phase.value = 'scanning'
    error.value = null
    statusMessage.value = null
    const scan = useScanStore()
    try {
      if (scan.loading) {
        await new Promise<void>((resolve) => {
          const stop = scan.$subscribe(() => {
            if (!scan.loading) {
              stop()
              resolve()
            }
          })
          if (!scan.loading) {
            stop()
            resolve()
          }
        })
      } else {
        await scan.scan('auto', { silentFallback: true })
      }
      if (!isCurrent()) return
      if (scan.error) {
        error.value = humanizeError(scan.error)
        phase.value = 'idle'
        return
      }
      const cfg = await ipc.getConfig()
      if (!isCurrent()) return
      const presetById = new Map(cfg.presets.map((p) => [p.id, p]))
      items.value = scan.recommended
        .filter((n) => n.autoMigrate)
        .map((n) => {
          const preset = n.matchedPreset ? presetById.get(n.matchedPreset) : undefined
          return {
            path: n.path,
            presetId: n.matchedPreset,
            name: preset?.name ?? n.displayName,
            sizeBytes: n.sizeBytes,
            hint: hintForCategory(preset?.category),
            checked: true,
            status: 'pending' as const,
            note: null,
            reason: null,
            migrationId: null,
          }
        })
        .sort((a, b) => b.sizeBytes - a.sizeBytes)
      phase.value = 'review'
    } catch (e) {
      if (!isCurrent()) return
      error.value = humanizeError(e)
      phase.value = 'idle'
    }
  }

  async function cancelScan() {
    if (phase.value !== 'scanning') return
    scanRunId += 1
    phase.value = 'idle'
    try {
      await useScanStore().cancelScan()
    } catch (e) {
      error.value = humanizeError(e)
    }
  }

  function toggleItem(path: string) {
    const item = items.value.find((i) => i.path === path)
    if (item) item.checked = !item.checked
  }

  async function ensureRepositoryForSelectedDrive(): Promise<boolean> {
    const letter = selectedDrive.value
    if (letter === null) return false
    try {
      const cfg = await ipc.getConfig()
      const repo = cfg.repository.trim()
      const repoLetter = /^[A-Za-z]:/.test(repo) ? repo[0]!.toUpperCase() : null
      if (repoLetter !== letter) {
        await ipc.saveConfig({ ...cfg, repository: `${letter}:/Migrated` })
      }
      return true
    } catch (e) {
      error.value = humanizeError(e)
      return false
    }
  }

  async function startMigrate() {
    if (phase.value !== 'review' || selectedDrive.value === null) return
    error.value = null
    if (!(await ensureRepositoryForSelectedDrive())) return
    cFreeBefore.value = cFreeBytes.value
    setAutoRescanBlocked(true)
    phase.value = 'migrating'
    cancelling.value = false
    freedBytes.value = 0
    progress.value = null
    vssDegraded.value = false
    needsRecovery.value = false
    undoFailures.value = []
    statusMessage.value = null

    const targets = items.value.filter((i) => i.checked)
    runTotal.value = targets.length
    let currentMigrationId: string | null = null
    let unlistenProgress: (() => void) | undefined
    let unlistenVss: (() => void) | undefined
    let cancelled = false
    try {
      unlistenProgress = await onProgress((event) => {
        if (currentMigrationId && event.taskId === `task-${currentMigrationId}`) {
          progress.value = event
        }
      })
      unlistenVss = await onVssDegraded(() => {
        vssDegraded.value = true
      })
      for (let idx = 0; idx < targets.length; idx += 1) {
        const item = targets[idx]!
        if (cancelled || cancelling.value) {
          item.status = 'cancelled'
          continue
        }
        currentIndex.value = idx + 1
        item.status = 'running'
        currentPath.value = item.path
        progress.value = null
        let report: PrecheckReport
        try {
          report = await ipc.precheckMigrate(item.path)
        } catch (e) {
          item.status = 'failed'
          item.reason = humanizeError(e)
          continue
        }
        if (cancelling.value) {
          item.status = 'cancelled'
          cancelled = true
          continue
        }
        if (!report.ok) {
          item.status = 'failed'
          item.reason = humanizeError(report.blockers[0] ?? '')
          continue
        }
        const occupied = report.warnings.some((w) => w.includes('占用') || w.includes('请先关闭'))
        const migrationId = crypto.randomUUID?.() ?? `m-${Date.now()}-${idx}`
        currentMigrationId = migrationId
        try {
          const migration = await ipc.startMigrate(
            migrationId, item.path, item.presetId, report.vssAvailable,
          )
          item.status = 'ok'
          item.migrationId = migrationId
          if (migration.status === 'old_pending_delete') {
            item.note = '原位置的旧文件还在 C 盘，没省出空间'
          } else {
            freedBytes.value += item.sizeBytes
          }
        } catch (e) {
          if (cancelling.value && String(e).includes('用户取消')) {
            item.status = 'cancelled'
            cancelled = true
            continue
          }
          const links = await ipc.listLinks().catch(() => [])
          const record = links.find((l) =>
            l.source.toLowerCase() === item.path.toLowerCase()
            && l.status === 'old_pending_delete')
          if (record) {
            item.status = 'ok'
            item.migrationId = record.id
            item.note = '原位置的旧文件还在 C 盘，没省出空间'
          } else {
            item.status = 'failed'
            item.reason = occupied ? '文件正在被使用，请先关闭相关程序后再试' : humanizeError(e)
          }
        }
        if (cancelling.value) cancelled = true
      }
      if (items.value.some((i) => i.status === 'failed')) {
        const advice = await ipc.getRecoveryAdvice().catch(() => [])
        needsRecovery.value = advice.length > 0
      }
    } finally {
      unlistenProgress?.()
      unlistenVss?.()
      currentPath.value = null
      progress.value = null
      phase.value = 'done'
      await loadDrives()
      setAutoRescanBlocked(false)
    }
  }

  async function cancelMigrate() {
    if (phase.value !== 'migrating') return
    cancelling.value = true
    try {
      await ipc.cancelMigrate()
    } catch (e) {
      cancelling.value = false
      error.value = humanizeError(e)
    }
  }

  async function undo() {
    if (undoing.value) return
    undoing.value = true
    undoFailures.value = []
    setAutoRescanBlocked(true)
    const okItems = items.value.filter((i) => i.status === 'ok' && i.migrationId)
    try {
      for (const item of okItems) {
        try {
          await ipc.startRestore(item.migrationId!, false)
          item.status = 'restored'
        } catch (e) {
          undoFailures.value.push(`${item.name}：${humanizeError(e, 'restore')}`)
        }
      }
      if (undoFailures.value.length === 0) {
        await loadDrives()
        reset()
        statusMessage.value = '已恢复原状'
      }
    } finally {
      setAutoRescanBlocked(false)
      undoing.value = false
    }
  }

  async function openRecycleBin() {
    try {
      await ipc.openRecycleBin()
    } catch (e) {
      error.value = humanizeError(e)
    }
  }

  function reset() {
    phase.value = 'idle'
    items.value = []
    progress.value = null
    currentPath.value = null
    error.value = null
    freedBytes.value = 0
    vssDegraded.value = false
    needsRecovery.value = false
    undoFailures.value = []
    currentIndex.value = 0
    runTotal.value = 0
    void loadDrives()
  }

  return {
    phase, drives, selectedDrive, items, currentPath, progress, cancelling,
    freedBytes, cFreeBytes, cFreeBefore, cTotalBytes, vssDegraded, needsRecovery, undoing,
    undoFailures, error, driveError, statusMessage, currentIndex, runTotal,
    targetCandidates, selectedTarget, checkedItems, checkedTotalBytes, migrating,
    loadDrives, selectDrive, startScan, cancelScan, toggleItem,
    startMigrate, cancelMigrate, undo, openRecycleBin, reset,
  }
})
