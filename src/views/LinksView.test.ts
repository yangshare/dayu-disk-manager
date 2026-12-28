// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'

const mocks = vi.hoisted(() => ({
  listLinks: vi.fn(),
  startRestore: vi.fn(),
  breakLink: vi.fn(),
  getRecoveryAdvice: vi.fn(),
  onProgress: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    listLinks: mocks.listLinks,
    startRestore: mocks.startRestore,
    breakLink: mocks.breakLink,
    getRecoveryAdvice: mocks.getRecoveryAdvice,
  },
}))
vi.mock('../ipc/events', () => ({ onProgress: mocks.onProgress }))

import LinksView from './LinksView.vue'

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  mocks.listLinks.mockReset().mockResolvedValue([])
  mocks.getRecoveryAdvice.mockReset().mockResolvedValue([])
  mocks.onProgress.mockReset().mockResolvedValue(vi.fn())
})

describe('LinksView 恢复建议', () => {
  it('有未完成任务时显示恢复建议', async () => {
    mocks.getRecoveryAdvice.mockResolvedValue([['m1', 'copied', '清 tmp 可重试']])
    const wrapper = mount(LinksView)
    await flushPromises()

    expect(wrapper.find('[data-testid="links-recovery-advice"]').exists()).toBe(true)
    expect(wrapper.text()).toContain('清 tmp 可重试')
  })
})
