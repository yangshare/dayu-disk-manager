<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch, type Component } from 'vue'
import { CircleAlert, Download, LoaderCircle, Sparkles, X } from '@lucide/vue'
import { acceptUpdate, dismissUpdate, retryUpdate, updateDialog } from '../composables/useUpdater'
import { formatSize } from '../ipc/types'

const state = computed(() => updateDialog.value)
const dismissible = computed(() => state.value?.phase === 'prompt' || state.value?.phase === 'error')

const primaryButton = ref<HTMLButtonElement | null>(null)

const title = computed(() => {
  switch (state.value?.phase) {
    case 'prompt': return '发现新版本'
    case 'downloading': return '正在下载更新'
    case 'installing': return '正在安装更新'
    case 'error': return '更新失败'
    default: return ''
  }
})

const icon = computed<Component>(() => {
  switch (state.value?.phase) {
    case 'downloading': return Download
    case 'installing': return LoaderCircle
    case 'error': return CircleAlert
    default: return Sparkles
  }
})

const iconClass = computed(() => state.value?.phase === 'error' ? 'dialog-icon-error' : 'dialog-icon-info')

const downloadedText = computed(() => {
  const current = state.value
  if (!current) return ''
  if (current.totalBytes && current.totalBytes > 0) {
    return `已下载 ${formatSize(current.downloadedBytes)} / ${formatSize(current.totalBytes)}`
  }
  return `已下载 ${formatSize(current.downloadedBytes)}`
})

function onBackdrop() {
  if (dismissible.value) dismissUpdate()
}

function onKeydown(event: KeyboardEvent) {
  if (event.key !== 'Escape' || !dismissible.value) return
  event.preventDefault()
  dismissUpdate()
}

// 进入可操作的阶段时把焦点放到主按钮上，回车即可触发
watch(() => state.value?.phase, async (phase) => {
  if (phase !== 'prompt' && phase !== 'error') return
  await nextTick()
  primaryButton.value?.focus()
})

onMounted(() => window.addEventListener('keydown', onKeydown))
onUnmounted(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <Transition name="dialog-pop">
    <div v-if="state" class="dialog-overlay" @mousedown.self="onBackdrop">
      <section
        class="dialog-card update-card"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="update-dialog-title"
        :data-phase="state.phase"
      >
        <header class="dialog-header">
          <span class="dialog-icon" :class="iconClass" aria-hidden="true">
            <component :is="icon" :size="19" :class="{ spinning: state.phase === 'installing' }" />
          </span>
          <div class="dialog-heading">
            <h3 id="update-dialog-title" class="dialog-title">{{ title }}</h3>
          </div>
          <button v-if="dismissible" class="dialog-close" type="button" aria-label="关闭" @click="dismissUpdate">
            <X :size="15" />
          </button>
        </header>

        <template v-if="state.phase === 'prompt'">
          <p class="dialog-message">
            发现新版本 <span class="update-version">v{{ state.version }}</span>，是否立即下载并安装？
          </p>
          <p v-if="state.currentVersion" class="update-hint">当前版本 v{{ state.currentVersion }}。安装完成后应用会自动重启。</p>
          <footer class="dialog-footer">
            <button class="button button-secondary dialog-button" type="button" data-test="update-later" @click="dismissUpdate">稍后</button>
            <button ref="primaryButton" class="button button-primary dialog-button" type="button" data-test="update-now" @click="acceptUpdate">立即更新</button>
          </footer>
        </template>

        <template v-else-if="state.phase === 'downloading'">
          <p class="dialog-message">正在下载新版本 v{{ state.version }}…</p>
          <div
            class="update-progress"
            role="progressbar"
            aria-label="下载进度"
            aria-valuemin="0"
            aria-valuemax="100"
            :aria-valuenow="state.percent ?? undefined"
          >
            <div
              class="update-progress-fill"
              :class="{ indeterminate: state.percent === null }"
              :style="state.percent === null ? undefined : { width: `${state.percent}%` }"
            />
          </div>
          <div class="update-progress-meta">
            <span>{{ downloadedText }}</span>
            <strong v-if="state.percent !== null">{{ state.percent }}%</strong>
          </div>
          <p class="update-hint">下载完成后会自动安装并重启应用，请保持网络畅通。</p>
        </template>

        <template v-else-if="state.phase === 'installing'">
          <p class="dialog-message">下载完成，正在安装新版本 v{{ state.version }}…</p>
          <div class="update-progress" role="progressbar" aria-label="安装进度">
            <div class="update-progress-fill indeterminate" />
          </div>
          <p class="update-hint">安装完成后应用会自动重启，请稍候。</p>
        </template>

        <template v-else>
          <p class="dialog-message">更新没有完成：{{ state.error }}</p>
          <footer class="dialog-footer">
            <button class="button button-secondary dialog-button" type="button" data-test="update-close" @click="dismissUpdate">关闭</button>
            <button ref="primaryButton" class="button button-primary dialog-button" type="button" data-test="update-retry" @click="retryUpdate">重试</button>
          </footer>
        </template>
      </section>
    </div>
  </Transition>
</template>

<style scoped>
.update-card { width: min(440px, 100%); }
.update-version { display: inline-block; padding: 1px 7px; border-radius: 999px; color: var(--accent-dark); background: #e7f2ff; font-size: 12px; font-weight: 700; }
.update-hint { margin: 10px 0 0; color: var(--text-tertiary); font-size: 11px; line-height: 1.6; }
.update-progress { height: 7px; margin-top: 14px; overflow: hidden; border-radius: 999px; background: var(--surface-muted); }
.update-progress-fill { height: 100%; border-radius: inherit; background: linear-gradient(90deg, var(--accent), #4aa3ff); transition: width .2s ease; }
.update-progress-fill.indeterminate { width: 38%; animation: update-slide 1.1s ease-in-out infinite; }
.update-progress-meta { display: flex; align-items: baseline; justify-content: space-between; margin-top: 7px; color: var(--text-tertiary); font-size: 11px; }
.update-progress-meta strong { color: var(--accent-dark); font-size: 12px; }
.spinning { animation: dialog-spin 1s linear infinite; }
@keyframes update-slide {
  0% { transform: translateX(-110%); }
  100% { transform: translateX(290%); }
}
@keyframes dialog-spin {
  to { transform: rotate(360deg); }
}
</style>
