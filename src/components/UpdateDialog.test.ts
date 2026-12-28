// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { nextTick } from 'vue'

const mocks = vi.hoisted(() => ({
  check: vi.fn(),
  relaunch: vi.fn(),
  downloadAndInstall: vi.fn(),
}))

vi.mock('@tauri-apps/plugin-updater', () => ({ check: mocks.check }))
vi.mock('@tauri-apps/plugin-process', () => ({ relaunch: mocks.relaunch }))

import UpdateDialog from './UpdateDialog.vue'
import { checkForUpdates, updateDialog } from '../composables/useUpdater'

function fakeUpdate() {
  return { version: '1.2.0', currentVersion: '1.1.0', downloadAndInstall: mocks.downloadAndInstall }
}

beforeEach(() => {
  vi.clearAllMocks()
  updateDialog.value = null
  mocks.relaunch.mockResolvedValue(undefined)
})

afterEach(() => {
  updateDialog.value = null
})

describe('UpdateDialog 更新流程', () => {
  it('发现新版本时展示版本信息，点「立即更新」后显示下载进度，完成后重启', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    let progress: ((event: unknown) => void) | undefined
    let finish: () => void = () => {}
    mocks.downloadAndInstall.mockImplementation((cb: (event: unknown) => void) => {
      progress = cb
      return new Promise<void>((resolve) => { finish = resolve })
    })

    const wrapper = mount(UpdateDialog)
    const flow = checkForUpdates(false)
    await flushPromises()

    expect(wrapper.text()).toContain('发现新版本')
    expect(wrapper.text()).toContain('v1.2.0')
    expect(wrapper.text()).toContain('v1.1.0')
    expect(wrapper.get('[data-test="update-now"]').text()).toBe('立即更新')
    expect(wrapper.get('[data-test="update-later"]').text()).toBe('稍后')
    expect(wrapper.get('.dialog-card').attributes('data-phase')).toBe('prompt')

    await wrapper.get('[data-test="update-now"]').trigger('click')
    await flushPromises()
    expect(mocks.downloadAndInstall).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('正在下载更新')
    expect(wrapper.get('.update-progress-fill').classes()).toContain('indeterminate')

    progress!({ event: 'Started', data: { contentLength: 1000 } })
    progress!({ event: 'Progress', data: { chunkLength: 250 } })
    await nextTick()
    expect(wrapper.text()).toContain('25%')
    expect(wrapper.text()).toContain('已下载 250 B / 1000 B')
    expect(wrapper.get('.update-progress-fill').classes()).not.toContain('indeterminate')
    expect(wrapper.get('.update-progress-fill').attributes('style')).toContain('width: 25%')

    progress!({ event: 'Finished' })
    await nextTick()
    expect(wrapper.text()).toContain('正在安装更新')
    expect(wrapper.find('[data-test="update-now"]').exists()).toBe(false)
    expect(wrapper.find('.dialog-close').exists()).toBe(false)

    finish()
    await flushPromises()
    expect(mocks.relaunch).toHaveBeenCalledTimes(1)
    expect(wrapper.find('.dialog-card').exists()).toBe(false)
    await flow
    wrapper.unmount()
  })

  it('点「稍后」或按 Esc 关闭弹窗且不下载', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    const wrapper = mount(UpdateDialog)

    const first = checkForUpdates(false)
    await flushPromises()
    await wrapper.get('[data-test="update-later"]').trigger('click')
    await first
    expect(wrapper.find('.dialog-card').exists()).toBe(false)

    const second = checkForUpdates(false)
    await flushPromises()
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await second
    expect(wrapper.find('.dialog-card').exists()).toBe(false)
    expect(mocks.downloadAndInstall).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('下载中按 Esc 和点关闭都不会关闭弹窗', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    let finish: () => void = () => {}
    mocks.downloadAndInstall.mockImplementation(() => new Promise<void>((resolve) => { finish = resolve }))
    const wrapper = mount(UpdateDialog)
    const flow = checkForUpdates(false)
    await flushPromises()
    await wrapper.get('[data-test="update-now"]').trigger('click')
    await flushPromises()

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await wrapper.get('.dialog-overlay').trigger('mousedown')
    await nextTick()
    expect(wrapper.find('.dialog-card').exists()).toBe(true)
    expect(updateDialog.value?.phase).toBe('downloading')

    finish()
    await flushPromises()
    await flow
    wrapper.unmount()
  })

  it('下载失败时在弹窗里显示原因，并可点「重试」重新下载', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    mocks.downloadAndInstall.mockRejectedValueOnce(new Error('网络断开')).mockResolvedValueOnce(undefined)
    const wrapper = mount(UpdateDialog)
    const flow = checkForUpdates(false)
    await flushPromises()
    await wrapper.get('[data-test="update-now"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('更新失败')
    expect(wrapper.text()).toContain('网络断开')
    expect(wrapper.get('.dialog-icon').classes()).toContain('dialog-icon-error')

    await wrapper.get('[data-test="update-retry"]').trigger('click')
    await flushPromises()
    expect(mocks.downloadAndInstall).toHaveBeenCalledTimes(2)
    expect(mocks.relaunch).toHaveBeenCalledTimes(1)
    expect(wrapper.find('.dialog-card').exists()).toBe(false)
    await flow
    wrapper.unmount()
  })
})
