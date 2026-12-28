<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref, watch, type Component } from 'vue'
import { CircleAlert, CircleCheck, Info, TriangleAlert, X } from '@lucide/vue'
import { answerDialog, currentDialog, type DialogKind } from '../composables/dialog'

const icons: Record<DialogKind, Component> = {
  info: Info,
  warning: TriangleAlert,
  error: CircleAlert,
  success: CircleCheck,
}

const primaryButton = ref<HTMLButtonElement | null>(null)

function confirm() {
  answerDialog(true)
}

function cancel() {
  answerDialog(false)
}

function onKeydown(event: KeyboardEvent) {
  if (!currentDialog.value) return
  if (event.key === 'Escape') {
    event.preventDefault()
    cancel()
    return
  }
  // 焦点不在按钮上时（例如点过正文），回车等同确认
  if (event.key === 'Enter' && !(event.target instanceof HTMLButtonElement)) {
    event.preventDefault()
    confirm()
  }
}

watch(currentDialog, async (dialog) => {
  if (!dialog) return
  await nextTick()
  primaryButton.value?.focus()
})

onMounted(() => window.addEventListener('keydown', onKeydown))
onUnmounted(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <Transition name="dialog-pop">
    <div v-if="currentDialog" class="dialog-overlay" @mousedown.self="cancel">
      <section
        :key="currentDialog.id"
        class="dialog-card"
        role="alertdialog"
        aria-modal="true"
        :aria-labelledby="`dialog-title-${currentDialog.id}`"
        :aria-describedby="`dialog-message-${currentDialog.id}`"
        :data-kind="currentDialog.kind"
      >
        <header class="dialog-header">
          <span class="dialog-icon" :class="`dialog-icon-${currentDialog.kind}`" aria-hidden="true">
            <component :is="icons[currentDialog.kind]" :size="19" />
          </span>
          <div class="dialog-heading">
            <h3 :id="`dialog-title-${currentDialog.id}`" class="dialog-title">{{ currentDialog.title }}</h3>
          </div>
          <button class="dialog-close" type="button" aria-label="关闭" @click="cancel">
            <X :size="15" />
          </button>
        </header>
        <p :id="`dialog-message-${currentDialog.id}`" class="dialog-message">{{ currentDialog.message }}</p>
        <footer class="dialog-footer">
          <button
            v-if="currentDialog.cancelLabel !== null"
            class="button button-secondary dialog-button"
            type="button"
            data-test="dialog-cancel"
            @click="cancel"
          >{{ currentDialog.cancelLabel }}</button>
          <button
            ref="primaryButton"
            class="button button-primary dialog-button"
            type="button"
            data-test="dialog-ok"
            @click="confirm"
          >{{ currentDialog.okLabel }}</button>
        </footer>
      </section>
    </div>
  </Transition>
</template>
