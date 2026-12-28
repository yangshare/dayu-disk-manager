// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import type { CloseRequestedEvent } from '@tauri-apps/api/window'

const mocks = vi.hoisted(() => ({
  onCloseRequested: vi.fn(),
  destroy: vi.fn(),
  close: vi.fn(),
  ask: vi.fn(),
  scanDrive: vi.fn(),
  checkForUpdates: vi.fn(),
  push: vi.fn(),
  routeName: 'home',
  getVersion: vi.fn(),
  isTauri: true,
}))

vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => mocks.isTauri }))
vi.mock('@tauri-apps/api/app', () => ({ getVersion: mocks.getVersion }))
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    onCloseRequested: mocks.onCloseRequested,
    destroy: mocks.destroy,
    close: mocks.close,
    startDragging: vi.fn(),
    minimize: vi.fn(),
    toggleMaximize: vi.fn(),
  }),
}))
vi.mock('./composables/dialog', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./composables/dialog')>()
  return { ...actual, ask: mocks.ask }
})
vi.mock('vue-router', async () => {
  const { h } = await import('vue')
  return {
    RouterView: { name: 'RouterView', render: () => null },
    RouterLink: {
      name: 'RouterLink',
      props: ['to'],
      setup(_props: unknown, { slots }: { slots: { default?: () => unknown } }) {
        return () => h('a', slots.default?.() as never)
      },
    },
    useRoute: () => ({ name: mocks.routeName }),
    useRouter: () => ({ push: mocks.push }),
  }
})
vi.mock('./ipc/invoke', () => ({
  ipc: { scanDrive: mocks.scanDrive },
}))
vi.mock('./ipc/events', () => ({
  onProgress: vi.fn(async () => () => {}),
  onVssDegraded: vi.fn(async () => () => {}),
  onScanProgress: vi.fn(async () => () => {}),
  onScanInvalidated: vi.fn(async () => () => {}),
  onScanPatched: vi.fn(async () => () => {}),
}))
vi.mock('./composables/useUpdater', async () => {
  const { ref } = await import('vue')
  return {
    checkForUpdates: mocks.checkForUpdates,
    updateDialog: ref(null),
    acceptUpdate: vi.fn(),
    dismissUpdate: vi.fn(),
    retryUpdate: vi.fn(),
  }
})

import App from './App.vue'
import { useScanStore } from './stores/scan'
import { useMigrateStore } from './stores/migrate'

let closeHandler: ((event: CloseRequestedEvent) => void | Promise<void>) | null = null

beforeEach(async () => {
  const { createPinia, setActivePinia } = await import('pinia')
  setActivePinia(createPinia())
  vi.clearAllMocks()
  closeHandler = null
  mocks.onCloseRequested.mockReset().mockImplementation(async (handler: typeof closeHandler) => {
    closeHandler = handler
    return vi.fn()
  })
  mocks.ask.mockReset().mockResolvedValue(false)
  mocks.scanDrive.mockReset()
  mocks.checkForUpdates.mockReset().mockResolvedValue(undefined)
  mocks.destroy.mockReset().mockResolvedValue(undefined)
  mocks.close.mockReset().mockResolvedValue(undefined)
  mocks.push.mockReset()
  mocks.routeName = 'home'
  const { advancedMode } = await import('./composables/advancedMode')
  advancedMode.value = false
  mocks.getVersion.mockReset().mockResolvedValue('0.1.0')
  mocks.isTauri = true
})

async function mountApp() {
  const wrapper = mount(App)
  await flushPromises()
  return wrapper
}

function closeEvent() {
  return { preventDefault: vi.fn() } as unknown as CloseRequestedEvent
}

describe('App 关闭窗口确认', () => {
  it('注册关闭拦截；用户取消时阻止关闭且不销毁窗口', async () => {
    await mountApp()
    expect(closeHandler).not.toBeNull()

    const event = closeEvent()
    mocks.ask.mockResolvedValueOnce(false)
    await closeHandler!(event)

    expect(event.preventDefault).toHaveBeenCalled()
    expect(mocks.ask).toHaveBeenCalledWith(
      '确定要关闭大禹磁盘管理器吗？',
      expect.objectContaining({ title: '关闭确认', okLabel: '关闭', cancelLabel: '取消', kind: 'info' }),
    )
    expect(mocks.destroy).not.toHaveBeenCalled()
  })

  it('用户确认后销毁窗口完成关闭', async () => {
    await mountApp()
    mocks.ask.mockResolvedValueOnce(true)

    await closeHandler!(closeEvent())

    expect(mocks.destroy).toHaveBeenCalledTimes(1)
  })

  it('扫描进行中提示将中断扫描', async () => {
    useScanStore().loading = true
    await mountApp()
    mocks.ask.mockResolvedValueOnce(false)

    await closeHandler!(closeEvent())

    expect(mocks.ask).toHaveBeenCalledWith(
      '正在扫描中，关闭窗口将中断扫描。确定要关闭吗？',
      expect.objectContaining({ kind: 'warning' }),
    )
  })

  it('迁移进行中提示将中断迁移', async () => {
    useMigrateStore().running = true
    await mountApp()
    mocks.ask.mockResolvedValueOnce(false)

    await closeHandler!(closeEvent())

    expect(mocks.ask).toHaveBeenCalledWith(
      '正在迁移中，关闭窗口将中断迁移。确定要关闭吗？',
      expect.objectContaining({ kind: 'warning' }),
    )
  })

  it('确认框未关闭时重复触发关闭不会叠加多个弹窗', async () => {
    await mountApp()
    let resolveAsk: (value: boolean) => void = () => {}
    mocks.ask.mockReturnValueOnce(new Promise<boolean>((resolve) => { resolveAsk = resolve }))

    const first = closeHandler!(closeEvent())
    const second = closeHandler!(closeEvent())
    expect(mocks.ask).toHaveBeenCalledTimes(1)

    resolveAsk(false)
    await first
    await second
    expect(mocks.destroy).not.toHaveBeenCalled()
  })

  it('点击标题栏关闭按钮调用窗口 close，由关闭拦截统一确认', async () => {
    const wrapper = await mountApp()
    await wrapper.get('.traffic-close').trigger('click')
    expect(mocks.close).toHaveBeenCalledTimes(1)
  })
})

describe('App 启动行为', () => {
  it('挂载后不自动发起扫描 IPC', async () => {
    await mountApp()
    expect(mocks.scanDrive).not.toHaveBeenCalled()
  })
})

describe('App 简化模式导航', () => {
  it('默认只显示一键腾空间，不显示高级导航', async () => {
    const wrapper = await mountApp()
    expect(wrapper.text()).toContain('一键腾空间')
    expect(wrapper.text()).not.toContain('扫描分析')
    expect(wrapper.text()).toContain('高级模式')
  })

  it('点击高级模式后显示原五项导航', async () => {
    const wrapper = await mountApp()
    await wrapper.get('[data-testid="toggle-advanced"]').trigger('click')
    expect(wrapper.text()).toContain('扫描分析')
    expect(wrapper.text()).toContain('软链接管理')
    expect(wrapper.text()).toContain('操作历史')
    expect(wrapper.text()).toContain('退出高级模式')
  })

  it('在高级页面退出高级模式时跳回首页', async () => {
    mocks.routeName = 'scan'
    const wrapper = await mountApp()
    await wrapper.get('[data-testid="toggle-advanced"]').trigger('click')
    await wrapper.get('[data-testid="toggle-advanced"]').trigger('click')
    expect(mocks.push).toHaveBeenCalledWith('/home')
  })

  it('首页搬家进行中提示将中断迁移', async () => {
    const { useHomeStore } = await import('./stores/home')
    useHomeStore().phase = 'migrating'
    await mountApp()
    mocks.ask.mockResolvedValueOnce(false)
    await closeHandler!(closeEvent())
    expect(mocks.ask).toHaveBeenCalledWith(
      '正在迁移中，关闭窗口将中断迁移。确定要关闭吗？',
      expect.objectContaining({ kind: 'warning' }),
    )
  })

  it('首页恢复原状进行中提示将中断恢复', async () => {
    const { useHomeStore } = await import('./stores/home')
    useHomeStore().undoing = true
    await mountApp()
    mocks.ask.mockResolvedValueOnce(false)
    await closeHandler!(closeEvent())
    expect(mocks.ask).toHaveBeenCalledWith(
      '正在恢复原状中，关闭窗口将中断恢复。确定要关闭吗？',
      expect.objectContaining({ kind: 'warning' }),
    )
  })
})

describe('App 左下角版本号', () => {
  it('显示运行时版本号', async () => {
    const wrapper = await mountApp()
    expect(mocks.getVersion).toHaveBeenCalledTimes(1)
    expect(wrapper.get('[data-testid="app-version"]').text()).toBe('版本号：v0.1.0')
    expect(wrapper.get('.sidebar-footer').text()).toContain('本地运行 · 数据不上传')
  })

  it('取版本失败时不显示版本行', async () => {
    mocks.getVersion.mockRejectedValue(new Error('boom'))
    const wrapper = await mountApp()
    expect(wrapper.find('[data-testid="app-version"]').exists()).toBe(false)
    expect(wrapper.get('.sidebar-footer').text()).not.toContain('v')
  })

  it('非 Tauri 环境不取版本也不显示', async () => {
    mocks.isTauri = false
    const wrapper = await mountApp()
    expect(mocks.getVersion).not.toHaveBeenCalled()
    expect(wrapper.find('[data-testid="app-version"]').exists()).toBe(false)
  })
})
