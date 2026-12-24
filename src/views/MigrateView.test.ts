// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'

const mocks = vi.hoisted(() => ({
  precheckMigrate: vi.fn(),
  startMigrate: vi.fn(),
  cancelMigrate: vi.fn(),
  onProgress: vi.fn(),
  onVssDegraded: vi.fn(),
  push: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    precheckMigrate: mocks.precheckMigrate,
    startMigrate: mocks.startMigrate,
    cancelMigrate: mocks.cancelMigrate,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onVssDegraded: mocks.onVssDegraded,
}))
vi.mock('vue-router', () => ({
  useRoute: () => ({ query: { src: 'C:\\src' } }),
  useRouter: () => ({ push: mocks.push }),
}))

import MigrateView from './MigrateView.vue'
import { useMigrateStore } from '../stores/migrate'

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  mocks.precheckMigrate.mockResolvedValue({
    ok: true,
    warnings: [],
    blockers: [],
    sourceSizeBytes: 1024,
    targetFreeBytes: 2048,
    vssAvailable: true,
  })
  mocks.onProgress.mockResolvedValue(vi.fn())
  mocks.onVssDegraded.mockResolvedValue(vi.fn())
})

describe('MigrateView', () => {
  it('不再渲染以管理员重启按钮，启用 VSS 时提示授权不会重启软件', async () => {
    const wrapper = mount(MigrateView)
    await flushPromises()

    expect(wrapper.text()).not.toContain('以管理员重启')
    expect(wrapper.find('.vss-unavailable').exists()).toBe(false)
    expect(wrapper.text()).toContain('首次启用快照可能弹出一次系统管理员授权')
    expect(wrapper.text()).toContain('不会重启软件')
  })

  it('存在 vssNotice 时渲染降级提示横幅', async () => {
    const wrapper = mount(MigrateView)
    await flushPromises()

    const store = useMigrateStore()
    store.vssNotice = '未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）'
    await flushPromises()

    const banner = wrapper.find('.notice-warn')
    expect(banner.exists()).toBe(true)
    expect(banner.text()).toContain('未获得快照管理员授权')
  })
})
