<script setup lang="ts">
import { computed, onMounted } from 'vue'
import { useRouter } from 'vue-router'
import { ask } from '@tauri-apps/plugin-dialog'
import { LoaderCircle, Sparkles, Square } from '@lucide/vue'
import { useHomeStore } from '../stores/home'
import { useScanStore } from '../stores/scan'
import { advancedMode } from '../composables/advancedMode'
import { formatSize } from '../ipc/types'
import SizeCell from '../components/SizeCell.vue'

const store = useHomeStore()
const scanStore = useScanStore()
const router = useRouter()

onMounted(() => {
  void store.loadDrives()
})

const usedPercent = computed(() => {
  if (store.cTotalBytes === null || store.cFreeBytes === null || store.cTotalBytes <= 0) return 0
  return Math.round(((store.cTotalBytes - store.cFreeBytes) / store.cTotalBytes) * 100)
})

function formatCount(value: number): string {
  return value.toLocaleString('zh-CN')
}

// 首页不展示技术词，扫描阶段用“正在做什么 + 实时计数”让用户看到扫描在动。
const scanActivity = computed(() => {
  const progress = scanStore.progress
  if (!progress) return '正在准备开始查看…'
  switch (progress.currentPhase) {
    case 'reading_mft':
      return progress.estimatedRecordSlots > 0
        ? `正在读取文件记录 · 已读取 ${formatCount(progress.scannedRecords)} / ${formatCount(progress.estimatedRecordSlots)} 条`
        : `正在读取文件记录 · 已读取 ${formatCount(progress.scannedRecords)} 条`
    case 'aggregating':
      return `正在整理目录结构 · 已找到 ${formatCount(progress.scannedFiles)} 个文件`
    case 'annotating':
      return `正在分析目录大小 · 已分析 ${formatCount(progress.scannedDirs)} 个目录 · ${formatCount(progress.scannedFiles)} 个文件`
    case 'walking_fs':
      return `正在查看文件夹 · 已查看 ${formatCount(progress.scannedDirs)} 个目录 · ${formatCount(progress.scannedFiles)} 个文件`
  }
})

const scanPercent = computed<number | null>(() => {
  const progress = scanStore.progress
  if (!progress || progress.currentPhase !== 'reading_mft' || progress.estimatedRecordSlots <= 0) return null
  const ratio = progress.scannedRecords / progress.estimatedRecordSlots
  return Math.max(0, Math.min(100, Math.floor(ratio * 100)))
})

async function confirmCancelScan() {
  const ok = await ask('确定停止扫描吗？', {
    title: '停止扫描',
    okLabel: '停止',
    cancelLabel: '继续',
    kind: 'warning',
  })
  if (ok) await store.cancelScan()
}

function retryAfterError() {
  if (store.driveError && !store.error) void store.loadDrives()
  else void store.startScan()
}

const itemsTotalBytes = computed(() => store.items.reduce((sum, i) => sum + i.sizeBytes, 0))

const transferText = computed(() => {
  const t = store.progress?.transfer
  if (!t) return null
  if (t.totalBytes !== undefined) {
    return `已处理 ${formatSize(t.completedBytes)} / ${formatSize(t.totalBytes)}`
  }
  return `正在清点文件（已找到 ${formatSize(t.completedBytes)}）`
})

function onTargetChange(event: Event) {
  const value = (event.target as HTMLSelectElement).value
  void store.selectDrive(value)
}

function goAdvanced() {
  advancedMode.value = true
  void router.push('/scan')
}

function goSettings() {
  advancedMode.value = true
  void router.push('/settings')
}

function goLinks() {
  advancedMode.value = true
  void router.push('/links')
}

const HUMAN_STEPS = ['检查能不能搬', '复制文件', '检查复制结果', '完成']

const currentName = computed(() =>
  store.items.find((i) => i.status === 'running')?.name ?? '')

const currentStepIndex = computed(() => {
  const stage = store.progress?.stage
  if (!stage || stage === 'snapshot') return 0
  if (stage === 'copying') return 1
  if (stage === 'verifying' || stage === 'renaming_source' || stage === 'syncing') return 2
  return 3
})

const okItems = computed(() => store.items.filter((i) => i.status === 'ok'))
const failedItems = computed(() => store.items.filter((i) => i.status === 'failed'))
const cancelledCount = computed(() => store.items.filter((i) => i.status === 'cancelled').length)
const pendingCleanupItems = computed(() => store.items.filter((i) => i.status === 'ok' && i.note))
const actualFreed = computed<number | null>(() => {
  if (store.cFreeBefore === null || store.cFreeBytes === null) return null
  return Math.max(0, store.cFreeBytes - store.cFreeBefore)
})

async function confirmCancel() {
  const ok = await ask('确定停止吗？已经复制一半的文件会自动清理，不会损坏原来的数据。', {
    title: '停止搬家',
    okLabel: '停止',
    cancelLabel: '继续搬',
    kind: 'warning',
  })
  if (ok) await store.cancelMigrate()
}

async function confirmUndo() {
  const ok = await ask('确定把刚搬走的目录搬回原来的位置吗？', {
    title: '恢复原状',
    okLabel: '恢复',
    cancelLabel: '取消',
  })
  if (ok) await store.undo()
}
</script>

<template>
  <div class="page home-page">
    <header class="page-header">
      <div>
        <p class="eyebrow">磁盘清理</p>
        <h2>一键腾空间</h2>
        <p class="page-subtitle">把占地方的大目录搬到别的盘，C 盘就空出来了。</p>
      </div>
    </header>

    <div v-if="store.error || store.driveError" class="notice notice-error home-error" data-testid="home-error">
      {{ store.error ?? store.driveError }}
      <button v-if="store.phase === 'idle'" class="button button-secondary" data-testid="home-retry" @click="retryAfterError">重试</button>
    </div>

    <section v-if="store.phase === 'idle'" class="home-panel home-panel-idle" data-testid="home-idle">
      <div class="capacity-card">
        <template v-if="store.cTotalBytes !== null && store.cFreeBytes !== null">
          <strong>C 盘已用 {{ formatSize(store.cTotalBytes - store.cFreeBytes) }} / 共 {{ formatSize(store.cTotalBytes) }}，只剩 {{ formatSize(store.cFreeBytes) }}</strong>
          <div class="capacity-bar"><div class="capacity-fill" :style="{ width: `${usedPercent}%` }" /></div>
        </template>
        <strong v-else>暂时读不到 C 盘信息</strong>
      </div>

      <div class="home-idle-side">
        <div v-if="store.statusMessage" class="notice notice-success">{{ store.statusMessage }}</div>

        <button class="button button-primary button-large" data-testid="home-start" @click="store.startScan()">
          <Sparkles :size="17" /> 一键给 C 盘腾空间
        </button>
        <p class="home-note">扫描只查看，不会改动任何文件</p>
        <p class="home-note" data-testid="home-uac-hint">如果 Windows 弹出授权提示，请点“是”；点“否”也能用，只是慢一点</p>
      </div>
    </section>

    <section v-else-if="store.phase === 'scanning'" class="home-panel home-panel-center" data-testid="home-scanning">
      <div class="home-loading">
        <LoaderCircle :size="28" class="spinning" />
        <strong>正在看看 C 盘里哪些东西可以搬走…</strong>
        <span class="home-scan-activity" data-testid="home-scan-activity">{{ scanActivity }}</span>
        <div
          class="home-scan-progress"
          data-testid="home-scan-progress"
          :class="{ determinate: scanPercent !== null }"
          role="progressbar"
          aria-label="扫描进度"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="scanPercent ?? undefined"
        >
          <div class="home-scan-progress-fill" :style="scanPercent !== null ? { width: `${scanPercent}%` } : undefined" />
        </div>
      </div>
      <button class="button button-secondary" data-testid="home-scan-cancel" :disabled="scanStore.cancelling" @click="confirmCancelScan">
        <Square :size="14" /> 停止扫描
      </button>
    </section>

    <section v-else-if="store.phase === 'review' && store.items.length > 0" class="home-panel" data-testid="home-review">
      <h3 class="home-heading">发现 {{ store.items.length }} 个可以搬走的目录，共 {{ formatSize(itemsTotalBytes) }}</h3>
      <ul class="home-list">
        <li v-for="item in store.items" :key="item.path" class="home-item" data-testid="home-item">
          <label class="home-item-label">
            <input type="checkbox" :checked="item.checked" @change="store.toggleItem(item.path)" />
            <strong class="home-item-name">{{ item.name }}</strong>
            <SizeCell :bytes="item.sizeBytes" />
            <span class="muted">{{ item.hint }}</span>
          </label>
        </li>
      </ul>

      <div class="home-review-bar">
        <div v-if="store.targetCandidates.length > 0" class="home-target">
          <label for="home-target-select">要搬到：</label>
          <select id="home-target-select" data-testid="home-target" :value="store.selectedDrive ?? ''" @change="onTargetChange">
            <option v-for="d in store.targetCandidates" :key="d.letter" :value="d.letter">
              {{ d.letter }} 盘（还剩 {{ formatSize(d.freeBytes) }}）
            </option>
          </select>
        </div>
        <div v-else-if="store.drives.length === 0" class="notice notice-warn" data-testid="home-no-drives">
          暂时读不到磁盘信息
          <button class="button button-secondary" data-testid="home-retry-drives" @click="store.loadDrives()">重试读取磁盘</button>
        </div>
        <div v-else class="notice notice-warn" data-testid="home-no-target">
          没有找到可以搬去的其他硬盘分区
          <button class="button button-secondary" data-testid="home-go-settings" @click="goSettings">去设置</button>
        </div>

        <button
          class="button button-primary button-large"
          data-testid="home-migrate"
          :disabled="store.checkedItems.length === 0 || !store.selectedDrive"
          @click="store.startMigrate()"
        >
          一键搬家，腾出 {{ formatSize(store.checkedTotalBytes) }}
        </button>
      </div>
      <p class="home-note" data-testid="home-uac-hint">如果 Windows 弹出授权提示，请点“是”；点“否”也能用，只是慢一点</p>
    </section>

    <section v-else-if="store.phase === 'review'" class="home-panel home-empty" data-testid="home-empty">
      <strong>没有找到可以一键搬走的目录</strong>
      <p class="home-note">C 盘里没有发现常见的大目录，比如微信、QQ 文件。</p>
      <div class="home-actions">
        <button class="button button-primary" data-testid="home-go-advanced" @click="goAdvanced">去高级模式看看所有目录</button>
        <button class="button button-secondary" data-testid="home-rescan" @click="store.startScan()">重新扫描</button>
      </div>
    </section>

    <section v-else-if="store.phase === 'migrating'" class="home-panel" data-testid="home-migrating">
      <div class="home-migrate-head">
        <h3 class="home-heading">正在搬家：第 {{ store.currentIndex }}/{{ store.runTotal }} 个 · {{ currentName }}</h3>
        <button class="button button-secondary" data-testid="home-cancel" :disabled="store.cancelling" @click="confirmCancel">
          <Square :size="14" /> 停止搬家
        </button>
      </div>
      <ol class="home-steps">
        <li
          v-for="(step, i) in HUMAN_STEPS"
          :key="step"
          :class="{ done: i < currentStepIndex, current: i === currentStepIndex }"
        >
          {{ step }}
        </li>
      </ol>
      <div class="capacity-bar"><div class="capacity-fill" :style="{ width: `${store.progress?.percent ?? 0}%` }" /></div>
      <p class="home-note">
        <strong>{{ store.progress?.percent ?? 0 }}%</strong>
        <template v-if="transferText"> · {{ transferText }}</template>
      </p>
    </section>

    <section v-else-if="store.phase === 'done'" class="home-panel" data-testid="home-result">
      <h3 class="home-heading" data-testid="home-result-title">
        <template v-if="store.freedBytes > 0">✅ 已搬到新盘 {{ formatSize(store.freedBytes) }}</template>
        <template v-else-if="okItems.length > 0">已搬到新盘，但原位置的旧文件还没清理，C 盘暂时没省出空间</template>
        <template v-else>这次没有搬走目录</template>
      </h3>
      <p class="home-note" data-testid="home-c-free">
        <template v-if="store.cFreeBytes !== null">
          C 盘现在剩 {{ formatSize(store.cFreeBytes) }}<template v-if="store.cFreeBefore !== null">（搬之前剩 {{ formatSize(store.cFreeBefore) }}）</template>
        </template>
        <template v-else>暂时读不到 C 盘剩余空间</template>
      </p>
      <p v-if="actualFreed !== null && store.freedBytes > 0 && actualFreed >= store.freedBytes / 2" class="home-note" data-testid="home-actual-freed">
        C 盘已多出 {{ formatSize(actualFreed) }}
      </p>
      <div v-else-if="store.freedBytes > 0" class="home-recycle" data-testid="home-recycle-hint">
        <p class="home-note">原来的文件还在回收站里占着 C 盘空间。打开回收站，点“清空回收站”后，C 盘才会多出这 {{ formatSize(store.freedBytes) }}。</p>
        <button class="button button-secondary" data-testid="home-open-recycle" @click="store.openRecycleBin()">打开回收站</button>
      </div>
      <ul v-if="okItems.length > 0" class="home-list">
        <li v-for="item in okItems" :key="item.path" class="home-item home-item-label">
          <strong>{{ item.name }}</strong>
          <SizeCell :bytes="item.sizeBytes" />
          <span v-if="item.note" class="muted">{{ item.note }}</span>
        </li>
      </ul>
      <ul v-if="failedItems.length > 0" class="home-list">
        <li v-for="item in failedItems" :key="item.path" class="home-item home-fail">
          没搬成：{{ item.name }}（{{ item.reason }}）
        </li>
      </ul>
      <p v-if="cancelledCount > 0" class="home-note">已停止，剩余 {{ cancelledCount }} 个没有搬</p>
      <p v-if="pendingCleanupItems.length > 0" class="home-note" data-testid="home-pending-cleanup">
        有 {{ pendingCleanupItems.length }} 个目录的原位置旧文件还留在 C 盘，没省出这部分空间。
        <button class="button button-secondary" data-testid="home-go-links-cleanup" @click="goLinks">去高级模式处理</button>
      </p>
      <p v-if="store.needsRecovery" class="home-note">
        有未完成的搬家任务，请到高级模式查看处理办法。
        <button class="button button-secondary" data-testid="home-go-links" @click="goLinks">去查看</button>
      </p>
      <p v-if="store.vssDegraded" class="home-note">有文件正在使用，已自动用普通方式完成，不影响结果。</p>
      <ul v-if="store.undoFailures.length > 0" class="home-list">
        <li v-for="(failure, i) in store.undoFailures" :key="i" class="home-item home-fail">恢复失败：{{ failure }}</li>
      </ul>
      <div class="home-actions">
        <button class="button button-primary" data-testid="home-done" :disabled="store.undoing" @click="store.reset()">完成</button>
        <button
          v-if="okItems.length > 0"
          class="button button-secondary"
          data-testid="home-undo"
          :disabled="store.undoing"
          @click="confirmUndo"
        >
          {{ store.undoing ? '正在恢复原状…' : '搬错了？恢复原状' }}
        </button>
      </div>
    </section>
  </div>
</template>

<style scoped>
.home-panel { display: flex; flex-direction: column; align-items: flex-start; gap: 14px; width: 100%; padding: 22px 24px; border: 1px solid var(--line); border-radius: 12px; background: var(--surface); }
.home-panel-idle { display: grid; grid-template-columns: minmax(0, 1.5fr) minmax(260px, 1fr); align-items: center; gap: 20px 32px; }
.home-idle-side { display: flex; flex-direction: column; align-items: flex-start; gap: 10px; min-width: 0; }
.home-panel-center { align-items: center; text-align: center; }
.capacity-card { display: flex; flex-direction: column; gap: 10px; width: 100%; min-width: 0; }
.capacity-card strong { color: var(--text-primary); font-size: 15px; }
.capacity-bar { width: 100%; height: 8px; overflow: hidden; border-radius: 4px; background: #e9e9ed; }
.capacity-fill { height: 100%; border-radius: inherit; background: var(--accent); transition: width .3s ease; }
.home-note { margin: 0; color: var(--text-tertiary); font-size: 12px; line-height: 1.5; }
.home-loading { display: flex; flex-direction: column; align-items: center; gap: 8px; width: 100%; padding: 26px 0 10px; color: var(--accent); text-align: center; }
.home-loading strong { color: var(--text-primary); font-size: 14px; }
.home-scan-activity { color: var(--text-secondary); font-size: 12px; font-variant-numeric: tabular-nums; }
.home-scan-progress { position: relative; width: min(460px, 100%); height: 4px; margin-top: 4px; overflow: hidden; border-radius: 999px; background: #e7f2ff; }
.home-scan-progress-fill { height: 100%; border-radius: inherit; background: linear-gradient(90deg, var(--accent), #6db5ff); transition: width .35s ease; }
.home-scan-progress:not(.determinate) .home-scan-progress-fill { position: absolute; top: 0; left: 0; width: 36%; animation: home-scan-indeterminate 1.3s ease-in-out infinite; }
@keyframes home-scan-indeterminate {
  0% { transform: translateX(-110%); }
  100% { transform: translateX(300%); }
}
.home-heading { margin: 0; color: var(--text-primary); font-size: 15px; }
.home-list { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(300px, 100%), 1fr)); gap: 8px; width: 100%; margin: 0; padding: 0; list-style: none; }
.home-item { min-width: 0; padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface-soft); }
.home-item-label { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 10px; cursor: pointer; }
.home-item-name { color: var(--text-primary); font-size: 13px; }
.home-target { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; color: var(--text-secondary); font-size: 13px; }
.home-target select { min-height: 34px; padding: 0 10px; border: 1px solid var(--line); border-radius: 7px; background: white; }
.home-review-bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px 16px; width: 100%; }
.home-review-bar .notice { flex: 0 1 auto; }
.home-review-bar > .button { margin-left: auto; }
.home-migrate-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px 16px; width: 100%; }
.home-migrate-head .home-heading { flex: 1 1 240px; min-width: 0; }
.home-actions { display: flex; flex-wrap: wrap; gap: 8px; }
.home-empty { align-items: center; text-align: center; padding: 46px 24px; }
.home-empty .home-note { max-width: 460px; }
.home-steps { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 0; list-style: none; }
.home-steps li { padding: 4px 10px; border-radius: 999px; background: var(--surface-muted); color: var(--text-tertiary); font-size: 12px; }
.home-steps li.done { color: #18794e; background: #e8f8ef; }
.home-steps li.current { color: var(--accent-dark); background: #e2efff; font-weight: 650; }
.home-fail { color: #b42318; font-size: 12px; }
.home-error { display: inline-flex; align-items: center; gap: 8px; margin-bottom: 14px; }
.home-recycle { display: flex; flex-direction: column; align-items: flex-start; gap: 8px; width: 100%; max-width: 680px; padding: 10px 12px; border: 1px solid #f0d9a8; border-radius: 8px; background: #fff8e6; }
.notice-success { color: #18794e; background: #edf9f2; border: 1px solid #c9efd9; }
.notice-warn { color: #a96800; background: #fff3d8; border: 1px solid #f0d9a8; display: inline-flex; align-items: center; gap: 8px; }
.spinning { animation: spin 1s linear infinite; }
@keyframes spin { to { transform: rotate(360deg); } }
@media (max-width: 900px) {
  .home-panel-idle { grid-template-columns: 1fr; align-items: stretch; }
}
</style>
