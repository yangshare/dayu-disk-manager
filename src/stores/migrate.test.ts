// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { useMigrateStore } from './migrate'

const mocks = vi.hoisted(() => ({
  precheckMigrate: vi.fn(),
  startMigrate: vi.fn(),
  cancelMigrate: vi.fn(),
  onProgress: vi.fn(),
  onVssDegraded: vi.fn(),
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

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  mocks.precheckMigrate.mockResolvedValue({
    ok: true,
    warnings: [],
    blockers: [],
    sourceSizeBytes: 1024,
    targetFreeBytes: 2048,
    vssAvailable: false,
  })
  mocks.startMigrate.mockResolvedValue({ status: 'active' })
  mocks.onProgress.mockResolvedValue(vi.fn())
  mocks.onVssDegraded.mockResolvedValue(vi.fn())
})

describe('migrate store', () => {
  it('clears the previous migration result and progress when prechecking a new source', async () => {
    const store = useMigrateStore()
    store.progress = {
      taskId: 'task-previous',
      stage: 'cleaning',
      percent: 100,
      message: '迁移完成',
    }
    store.result = { ok: true, message: '迁移完成' }

    await store.precheck('D:\\new-source')

    expect(mocks.precheckMigrate).toHaveBeenCalledWith('D:\\new-source')
    expect(store.progress).toBeNull()
    expect(store.result).toBeNull()
    expect(store.report?.ok).toBe(true)
  })

  it('收到 vss-degraded 事件时关闭 VSS、保留预检上下文并在结果中标注未使用快照', async () => {
    mocks.precheckMigrate.mockResolvedValue({
      ok: true,
      warnings: [],
      blockers: [],
      sourceSizeBytes: 1024,
      targetFreeBytes: 2048,
      vssAvailable: true,
    })
    let degradedHandler: ((event: { reason: string }) => void) | null = null
    mocks.onVssDegraded.mockImplementation(async (handler: (event: { reason: string }) => void) => {
      degradedHandler = handler
      return vi.fn()
    })
    let resolveMigrate: (value: { status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValue(new Promise((resolve) => { resolveMigrate = resolve }))

    const store = useMigrateStore()
    await store.precheck('C:\\src')
    expect(store.enableVss).toBe(true)
    expect(store.report?.ok).toBe(true)

    const pending = store.run('m-1', 'C:\\src', null)
    await flushPromises()
    expect(degradedHandler).not.toBeNull()
    degradedHandler!({ reason: '未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）' })
    await flushPromises()

    expect(store.enableVss).toBe(false)
    expect(store.vssNotice).toContain('未获得快照管理员授权')
    expect(store.report?.ok).toBe(true)

    resolveMigrate({ status: 'active' })
    await pending
    expect(store.result?.ok).toBe(true)
    expect(store.result?.message).toContain('未使用 VSS 快照')
  })

  it('无降级事件时保留 VSS 且结果不附带降级说明', async () => {
    mocks.precheckMigrate.mockResolvedValue({
      ok: true,
      warnings: [],
      blockers: [],
      sourceSizeBytes: 1024,
      targetFreeBytes: 2048,
      vssAvailable: true,
    })
    mocks.startMigrate.mockResolvedValue({ status: 'old_pending_delete' })
    const store = useMigrateStore()
    await store.precheck('C:\\src')
    await store.run('m-2', 'C:\\src', null)

    expect(mocks.startMigrate).toHaveBeenCalledWith('m-2', 'C:\\src', null, true)
    expect(store.enableVss).toBe(true)
    expect(store.result?.message).toContain('旧目录未移入回收站')
    expect(store.result?.message).not.toContain('未使用 VSS 快照')
  })

  it('cleanup 同时取消进度与降级事件监听', async () => {
    const progressUnlisten = vi.fn()
    const vssUnlisten = vi.fn()
    mocks.onProgress.mockResolvedValue(progressUnlisten)
    mocks.onVssDegraded.mockResolvedValue(vssUnlisten)
    const store = useMigrateStore()
    await store.run('m-3', 'C:\\src', null)
    store.cleanup()
    expect(progressUnlisten).toHaveBeenCalledTimes(1)
    expect(vssUnlisten).toHaveBeenCalledTimes(1)
  })
})
