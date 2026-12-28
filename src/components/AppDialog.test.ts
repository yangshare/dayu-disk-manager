// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import AppDialog from './AppDialog.vue'
import { answerDialog, ask, currentDialog, message } from '../composables/dialog'

afterEach(() => {
  while (currentDialog.value) answerDialog(false)
  document.body.innerHTML = ''
})

describe('AppDialog 通用确认框', () => {
  it('渲染标题、正文与按钮，点主按钮确认并关闭', async () => {
    const wrapper = mount(AppDialog, { attachTo: document.body })
    const pending = ask('确定停止扫描吗？', { title: '停止扫描', okLabel: '停止', cancelLabel: '继续', kind: 'warning' })
    await flushPromises()
    expect(wrapper.get('.dialog-title').text()).toBe('停止扫描')
    expect(wrapper.get('.dialog-message').text()).toBe('确定停止扫描吗？')
    expect(wrapper.get('[data-test="dialog-ok"]').text()).toBe('停止')
    expect(wrapper.get('[data-test="dialog-cancel"]').text()).toBe('继续')
    expect(wrapper.get('.dialog-card').attributes('data-kind')).toBe('warning')
    expect(wrapper.get('.dialog-icon').classes()).toContain('dialog-icon-warning')
    expect(document.activeElement).toBe(wrapper.get('[data-test="dialog-ok"]').element)

    await wrapper.get('[data-test="dialog-ok"]').trigger('click')
    await expect(pending).resolves.toBe(true)
    await nextTick()
    expect(wrapper.find('.dialog-card').exists()).toBe(false)
    wrapper.unmount()
  })

  it('点取消按钮、右上角关闭按钮或点击遮罩都返回 false', async () => {
    const wrapper = mount(AppDialog)

    const byCancel = ask('取消测试', { cancelLabel: '继续' })
    await nextTick()
    await wrapper.get('[data-test="dialog-cancel"]').trigger('click')
    await expect(byCancel).resolves.toBe(false)

    const byClose = ask('关闭按钮测试')
    await nextTick()
    await wrapper.get('.dialog-close').trigger('click')
    await expect(byClose).resolves.toBe(false)

    const byBackdrop = ask('遮罩测试')
    await nextTick()
    await wrapper.get('.dialog-overlay').trigger('mousedown')
    await expect(byBackdrop).resolves.toBe(false)
    wrapper.unmount()
  })

  it('按 Esc 取消当前对话框', async () => {
    const wrapper = mount(AppDialog)
    const pending = ask('确定吗？')
    await nextTick()
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await expect(pending).resolves.toBe(false)
    await nextTick()
    expect(wrapper.find('.dialog-card').exists()).toBe(false)
    wrapper.unmount()
  })

  it('message 模式不显示取消按钮', async () => {
    const wrapper = mount(AppDialog)
    const pending = message('当前已是最新版本。', { title: '检查更新', kind: 'success' })
    await nextTick()
    expect(wrapper.find('[data-test="dialog-cancel"]').exists()).toBe(false)
    expect(wrapper.get('[data-test="dialog-ok"]').text()).toBe('知道了')
    expect(wrapper.get('.dialog-icon').classes()).toContain('dialog-icon-success')
    await wrapper.get('[data-test="dialog-ok"]').trigger('click')
    await expect(pending).resolves.toBeUndefined()
    wrapper.unmount()
  })

  it('连续两个请求按顺序展示，回答第一个后自动切到第二个', async () => {
    const wrapper = mount(AppDialog)
    const first = ask('第一个')
    const second = ask('第二个')
    await nextTick()
    expect(wrapper.get('.dialog-message').text()).toBe('第一个')
    await wrapper.get('[data-test="dialog-ok"]').trigger('click')
    await expect(first).resolves.toBe(true)
    await nextTick()
    expect(wrapper.get('.dialog-message').text()).toBe('第二个')
    await wrapper.get('[data-test="dialog-cancel"]').trigger('click')
    await expect(second).resolves.toBe(false)
    await flushPromises()
    expect(wrapper.find('.dialog-card').exists()).toBe(false)
    wrapper.unmount()
  })
})
