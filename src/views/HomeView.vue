<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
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

const elapsedNow = ref(Date.now())
let elapsedTimer: ReturnType<typeof setInterval> | undefined

function stopElapsedTimer() {
  if (elapsedTimer !== undefined) {
    clearInterval(elapsedTimer)
    elapsedTimer = undefined
  }
}

watch(() => scanStore.loading, (loading) => {
  stopElapsedTimer()
  if (!loading) return
  elapsedNow.value = Date.now()
  elapsedTimer = setInterval(() => { elapsedNow.value = Date.now() }, 500)
}, { immediate: true })

onUnmounted(stopElapsedTimer)

const elapsedText = computed(() => {
  const startedAt = scanStore.scanStartedAt
  const seconds = startedAt === null ? 0 : Math.max(0, Math.floor((elapsedNow.value - startedAt) / 1000))
  if (seconds < 60) return `${seconds} 秒`
  return `${Math.floor(seconds / 60)} 分 ${seconds % 60} 秒`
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

    <section v-if="store.phase === 'idle'" class="home-panel" data-testid="home-idle">
      <div class="capacity-card">
        <template v-if="store.cTotalBytes !== null && store.cFreeBytes !== null">
          <strong>C 盘已用 {{ formatSize(store.cTotalBytes - store.cFreeBytes) }} / 共 {{ formatSize(store.cTotalBytes) }}，只剩 {{ formatSize(store.cFreeBytes) }}</strong>
          <div class="capacity-bar"><div class="capacity-fill" :style="{ width: `${usedPercent}%` }" /></div>
        </template>
        <strong v-else>暂时读不到 C 盘信息</strong>
      </div>

      <div v-if="store.error" class="notice notice-error">
        {{ store.error }}
        <button class="button button-secondary" data-testid="home-retry" @click="store.startScan()">重试</button>
      </div>
      <div v-if="store.statusMessage" class="notice notice-success">{{ store.statusMessage }}</div>

      <button class="button button-primary button-large" data-testid="home-start" @click="store.startScan()">
        <Sparkles :size="17" /> 一键给 C 盘腾空间
      </button>
      <p class="home-note">扫描只查看，不会改动任何文件</p>
      <p class="home-note" data-testid="home-uac-hint">如果 Windows 弹出授权提示，请点“是”；点“否”也能用，只是慢一点</p>
    </section>

    <section v-else-if="store.phase === 'scanning'" class="home-panel" data-testid="home-scanning">
      <div class="home-loading">
        <LoaderCircle :size="28" class="spinning" />
        <strong>正在看看 C 盘里哪些东西可以搬走…</strong>
        <span class="home-note">已用时 {{ elapsedText }}</span>
      </div>
      <button class="button button-secondary" data-testid="home-scan-cancel" @click="confirmCancelScan">
        <Square :size="14" /> 停止扫描
      </button>
    </section>

    <section v-else-if="store.phase === 'review' && store.items.length > 0" class="home-panel" data-testid="home-review">
      <h3 class="home-heading">发现 {{ store.items.length }} 个可以搬走的目录，共 {{ formatSize(store.checkedTotalBytes) }}</h3>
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

      <div v-if="store.targetCandidates.length > 0" class="home-target">
        <label for="home-target-select">要搬到：</label>
        <select id="home-target-select" data-testid="home-target" :value="store.selectedDrive ?? ''" @change="onTargetChange">
          <option v-for="d in store.targetCandidates" :key="d.letter" :value="d.letter">
            {{ d.letter }} 盘（还剩 {{ formatSize(d.freeBytes) }}）
          </option>
        </select>
      </div>
      <div v-else class="notice notice-warn" data-testid="home-no-target">
        没有找到可以搬去的其他盘（需要 NTFS 格式的非系统盘）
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
  </div>
</template>

<style scoped>
.home-panel { display: flex; flex-direction: column; align-items: flex-start; gap: 14px; max-width: 760px; padding: 22px 24px; border: 1px solid var(--line); border-radius: 12px; background: var(--surface); }
.capacity-card { display: flex; flex-direction: column; gap: 10px; width: 100%; }
.capacity-card strong { color: var(--text-primary); font-size: 15px; }
.capacity-bar { height: 8px; overflow: hidden; border-radius: 4px; background: #e9e9ed; }
.capacity-fill { height: 100%; border-radius: inherit; background: var(--accent); transition: width .3s ease; }
.home-note { margin: 0; color: var(--text-tertiary); font-size: 12px; line-height: 1.5; }
.home-loading { display: flex; flex-direction: column; align-items: center; gap: 8px; width: 100%; padding: 26px 0; color: var(--accent); text-align: center; }
.home-loading strong { color: var(--text-primary); font-size: 14px; }
.home-heading { margin: 0; color: var(--text-primary); font-size: 15px; }
.home-list { display: flex; flex-direction: column; gap: 8px; width: 100%; margin: 0; padding: 0; list-style: none; }
.home-item { padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface-soft); }
.home-item-label { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; cursor: pointer; }
.home-item-name { color: var(--text-primary); font-size: 13px; }
.home-target { display: flex; align-items: center; gap: 8px; color: var(--text-secondary); font-size: 13px; }
.home-target select { min-height: 34px; padding: 0 10px; border: 1px solid var(--line); border-radius: 7px; background: white; }
.home-actions { display: flex; gap: 8px; }
.home-empty { align-items: center; text-align: center; padding: 46px 24px; }
.notice-success { color: #18794e; background: #edf9f2; border: 1px solid #c9efd9; }
.notice-warn { color: #a96800; background: #fff3d8; border: 1px solid #f0d9a8; display: inline-flex; align-items: center; gap: 8px; }
.spinning { animation: spin 1s linear infinite; }
@keyframes spin { to { transform: rotate(360deg); } }
</style>
