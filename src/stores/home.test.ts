// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { useHomeStore } from './home'
import type { Config, DriveSpace, TreeNode } from '../ipc/types'

const scanMock = vi.hoisted(() => {
  const listeners = new Set<() => void>()
  let loading = false
  return {
    error: null as string | null,
    recommended: [] as TreeNode[],
    scan: vi.fn(),
    cancelScan: vi.fn(),
    setAutoRescanBlocked: vi.fn(),
    get loading() { return loading },
    set loading(value: boolean) {
      loading = value
      listeners.forEach((cb) => cb())
    },
    $subscribe(cb: () => void) {
      listeners.add(cb)
      return () => { listeners.delete(cb) }
    },
  }
})

const mocks = vi.hoisted(() => ({
  listDrives: vi.fn(),
  getConfig: vi.fn(),
  saveConfig: vi.fn(),
  precheckMigrate: vi.fn(),
  startMigrate: vi.fn(),
  cancelMigrate: vi.fn(),
  listLinks: vi.fn(),
  startRestore: vi.fn(),
  getRecoveryAdvice: vi.fn(),
  openRecycleBin: vi.fn(),
  onProgress: vi.fn(),
  onVssDegraded: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    listDrives: mocks.listDrives,
    getConfig: mocks.getConfig,
    saveConfig: mocks.saveConfig,
    precheckMigrate: mocks.precheckMigrate,
    startMigrate: mocks.startMigrate,
    cancelMigrate: mocks.cancelMigrate,
    listLinks: mocks.listLinks,
    startRestore: mocks.startRestore,
    getRecoveryAdvice: mocks.getRecoveryAdvice,
    openRecycleBin: mocks.openRecycleBin,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onVssDegraded: mocks.onVssDegraded,
}))
vi.mock('./scan', () => ({
  useScanStore: () => scanMock,
  setAutoRescanBlocked: scanMock.setAutoRescanBlocked,
}))

const GB = 1024 ** 3

function drive(letter: string, freeBytes: number, overrides: Partial<DriveSpace> = {}): DriveSpace {
  return { letter, root: `${letter}:\\`, totalBytes: freeBytes * 2, freeBytes, isSystem: letter === 'C', isNtfs: true, isFixed: true, ...overrides }
}

function treeNode(path: string, overrides: Partial<TreeNode> = {}): TreeNode {
  return {
    path, displayName: path.split('\\').filter(Boolean).pop() ?? path, sizeBytes: 1024,
    linkedTargetSizeBytes: null, fileCount: 1, dirCount: 1, depth: 0, isReparse: false,
    reparseTag: null, isJunction: false, accessState: 'accessible', matchedPreset: null,
    category: null, autoMigrate: false, scanStatus: null, migrationId: null, childCount: 0,
    filteredChildCount: 0, ...overrides,
  }
}

function config(overrides: Partial<Config> = {}): Config {
  return {
    schemaVersion: 1,
    repository: 'D:/Migrated',
    scan: { minSizeMb: 500, excludePaths: [] },
    presets: [
      { id: 'wechat', name: '微信文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'wechat' },
      { id: 'qq', name: 'QQ 文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'qq' },
      { id: 'steam', name: 'Steam 游戏库', category: 'game_library', matchPaths: [], matchProcesses: [], autoMigrate: false, targetSubdir: 'steam' },
    ],
    ...overrides,
  }
}

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  scanMock.loading = false
  scanMock.error = null
  scanMock.recommended = []
  scanMock.scan.mockReset().mockResolvedValue(undefined)
  scanMock.cancelScan.mockReset().mockResolvedValue(true)
  scanMock.setAutoRescanBlocked.mockReset()
  mocks.listDrives.mockReset().mockResolvedValue([
    drive('C', 132 * GB, { totalBytes: 512 * GB }),
    drive('D', 210 * GB),
    drive('E', 900 * GB),
  ])
  mocks.getConfig.mockReset().mockResolvedValue(config())
  mocks.saveConfig.mockReset().mockResolvedValue(undefined)
  mocks.precheckMigrate.mockReset().mockResolvedValue({ ok: true, warnings: [], blockers: [], sourceSizeBytes: 1024, targetFreeBytes: 1e9, vssAvailable: true })
  mocks.startMigrate.mockReset().mockResolvedValue({ id: 'm-1', status: 'active' })
  mocks.cancelMigrate.mockReset().mockResolvedValue(true)
  mocks.listLinks.mockReset().mockResolvedValue([])
  mocks.startRestore.mockReset().mockResolvedValue(true)
  mocks.getRecoveryAdvice.mockReset().mockResolvedValue([])
  mocks.openRecycleBin.mockReset().mockResolvedValue(undefined)
  mocks.onProgress.mockReset().mockResolvedValue(vi.fn())
  mocks.onVssDegraded.mockReset().mockResolvedValue(vi.fn())
})

describe('home store 扫描与清单', () => {
  it('扫描后只保留一键迁移项，使用预设中文名、按大小降序并默认全勾选', async () => {
    scanMock.recommended = [
      treeNode('C:\\wechat', { sizeBytes: 300, matchedPreset: 'wechat', autoMigrate: true }),
      treeNode('C:\\steam', { sizeBytes: 900, matchedPreset: 'steam', autoMigrate: false }),
      treeNode('C:\\qq', { sizeBytes: 500, matchedPreset: 'qq', autoMigrate: true }),
    ]
    const store = useHomeStore()
    await store.startScan()

    expect(scanMock.scan).toHaveBeenCalledWith('auto', { silentFallback: true })
    expect(store.phase).toBe('review')
    expect(store.items.map((i) => i.name)).toEqual(['QQ 文件', '微信文件'])
    expect(store.items.every((i) => i.checked)).toBe(true)
    expect(store.items[0]?.hint).toBe('搬走后聊天记录照常能看')
    expect(store.checkedTotalBytes).toBe(800)
  })

  it('扫描失败回到 idle 并显示人话错误', async () => {
    scanMock.error = 'Win32 错误: 未知故障'
    const store = useHomeStore()
    await store.startScan()

    expect(store.phase).toBe('idle')
    expect(store.error).toBe('出了点问题，请再试一次')
  })

  it('没有可一键搬走的目录时进入 review 空状态', async () => {
    scanMock.recommended = [treeNode('C:\\steam', { matchedPreset: 'steam', autoMigrate: false })]
    const store = useHomeStore()
    await store.startScan()

    expect(store.phase).toBe('review')
    expect(store.items).toEqual([])
  })

  it('停止扫描后回到 idle，不拿旧推荐列表进入清单页', async () => {
    let resolveScan: () => void = () => {}
    scanMock.scan.mockReturnValueOnce(new Promise<void>((resolve) => { resolveScan = resolve }))
    scanMock.recommended = [treeNode('C:\\wechat', { matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()

    const pending = store.startScan()
    await Promise.resolve()
    await store.cancelScan()
    resolveScan()
    await pending

    expect(scanMock.cancelScan).toHaveBeenCalled()
    expect(store.phase).toBe('idle')
  })

  it('目标盘默认选已配置仓库所在盘，否则选剩余空间最大的合格盘', async () => {
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.selectedDrive).toBe('D')
    expect(store.targetCandidates.map((d) => d.letter)).toEqual(['D', 'E'])

    mocks.getConfig.mockResolvedValue(config({ repository: 'C:/Migrated' }))
    await store.loadDrives()
    expect(store.selectedDrive).toBe('E')
  })

  it('没有合格目标盘时 selectedDrive 为 null', async () => {
    mocks.listDrives.mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB })])
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.selectedDrive).toBeNull()
    expect(store.targetCandidates).toEqual([])
  })

  it('selectDrive 写回 repository；保存失败时回滚并显示人话错误', async () => {
    const store = useHomeStore()
    await store.loadDrives()
    await store.selectDrive('E')
    expect(mocks.saveConfig).toHaveBeenCalledWith(expect.objectContaining({ repository: 'E:/Migrated' }))
    expect(store.selectedDrive).toBe('E')

    mocks.saveConfig.mockRejectedValueOnce(new Error('store 错误: 磁盘只读'))
    await store.selectDrive('D')
    expect(store.selectedDrive).toBe('E')
    expect(store.error).toBe('出了点问题，请再试一次')
  })
})

describe('home store 搬家、取消与恢复原状', () => {
  async function ready(store: ReturnType<typeof useHomeStore>) {
    scanMock.recommended = [
      treeNode('C:\\wechat', { sizeBytes: 300, matchedPreset: 'wechat', autoMigrate: true }),
      treeNode('C:\\qq', { sizeBytes: 500, matchedPreset: 'qq', autoMigrate: true }),
    ]
    await store.loadDrives()
    await store.startScan()
  }

  it('全部成功：累加已腾出、刷新 C 盘剩余并进入完成页', async () => {
    let driveCalls = 0
    mocks.listDrives.mockImplementation(async () => {
      driveCalls += 1
      return [
        drive('C', driveCalls === 1 ? 132 * GB : 200 * GB, { totalBytes: 512 * GB }),
        drive('D', 210 * GB),
      ]
    })
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()

    expect(mocks.startMigrate).toHaveBeenCalledTimes(2)
    expect(mocks.startMigrate).toHaveBeenNthCalledWith(1, expect.any(String), 'C:\\qq', 'qq', true)
    expect(store.phase).toBe('done')
    expect(store.freedBytes).toBe(800)
    expect(store.cFreeBytes).toBe(200 * GB)
    expect(store.runTotal).toBe(2)
    expect(store.items.every((i) => i.status === 'ok')).toBe(true)
  })

  it('预检阻断跳过该项并继续其余项，原因转成人话', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.precheckMigrate.mockImplementation(async (path: string) => path === 'C:\\wechat'
      ? { ok: false, warnings: [], blockers: ['目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'], sourceSizeBytes: 300, targetFreeBytes: 100, vssAvailable: true }
      : { ok: true, warnings: [], blockers: [], sourceSizeBytes: 500, targetFreeBytes: 1e9, vssAvailable: true })

    await store.startMigrate()

    const wechat = store.items.find((i) => i.path === 'C:\\wechat')!
    expect(wechat.status).toBe('failed')
    expect(wechat.reason).toBe('目标盘空间不够了，换一个盘或清理空间后再试')
    expect(mocks.startMigrate).toHaveBeenCalledTimes(1)
    expect(store.freedBytes).toBe(500)
    expect(store.phase).toBe('done')
  })

  it('预检本身抛错时记该项失败并继续下一项，不做旧记录查询', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.precheckMigrate.mockImplementation(async (path: string) => {
      if (path === 'C:\\wechat') throw new Error('Win32 错误: 系统找不到指定的路径')
      return { ok: true, warnings: [], blockers: [], sourceSizeBytes: 1024, targetFreeBytes: 1e9, vssAvailable: true }
    })

    await store.startMigrate()

    expect(store.items.find((i) => i.path === 'C:\\wechat')!.status).toBe('failed')
    expect(store.items.find((i) => i.path === 'C:\\qq')!.status).toBe('ok')
    expect(mocks.listLinks).not.toHaveBeenCalled()
  })

  it('预检提示程序正在占用时，搬家失败原因提示先关闭程序', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.precheckMigrate.mockImplementation(async (path: string) => path === 'C:\\qq'
      ? { ok: true, warnings: ['源目录被进程占用，请先关闭 微信：wechat'], blockers: [], sourceSizeBytes: 500, targetFreeBytes: 1e9, vssAvailable: true }
      : { ok: true, warnings: [], blockers: [], sourceSizeBytes: 300, targetFreeBytes: 1e9, vssAvailable: true })
    mocks.startMigrate.mockRejectedValueOnce(new Error('IO 错误: 文件复制中断'))

    await store.startMigrate()

    const qq = store.items.find((i) => i.path === 'C:\\qq')!
    expect(qq.status).toBe('failed')
    expect(qq.reason).toBe('文件正在被使用，请先关闭相关程序后再试')
  })

  it('目标盘与已保存仓库不一致时先写回配置再开始搬家', async () => {
    mocks.listDrives.mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB }), drive('E', 900 * GB)])
    scanMock.recommended = [treeNode('C:\\wechat', { sizeBytes: 100, matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.selectedDrive).toBe('E')
    await store.startScan()
    await store.startMigrate()

    expect(mocks.saveConfig).toHaveBeenCalledWith(expect.objectContaining({ repository: 'E:/Migrated' }))
    expect(mocks.precheckMigrate).toHaveBeenCalled()
  })

  it('写回目标盘配置失败时不开始搬家、留在清单页并提示人话错误', async () => {
    mocks.listDrives.mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB }), drive('E', 900 * GB)])
    scanMock.recommended = [treeNode('C:\\wechat', { sizeBytes: 100, matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()
    await store.loadDrives()
    await store.startScan()
    mocks.saveConfig.mockRejectedValueOnce(new Error('store 错误: 磁盘只读'))
    await store.startMigrate()

    expect(mocks.precheckMigrate).not.toHaveBeenCalled()
    expect(store.phase).toBe('review')
    expect(store.error).toBe('出了点问题，请再试一次')
  })

  it('startMigrate 抛错但有 old_pending_delete 记录时改判成功并附注', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.startMigrate.mockRejectedValueOnce(new Error('迁移失败: 记录写入失败，oldPath 保留'))
    mocks.listLinks.mockResolvedValue([{
      id: 'm-9', source: 'C:\\qq', target: 'D:\\Migrated\\qq\\m-9\\data', preset: 'qq',
      createdAt: '', status: 'old_pending_delete', valid: true, broken: false,
    }])

    await store.startMigrate()

    const qq = store.items.find((i) => i.path === 'C:\\qq')!
    expect(qq.status).toBe('ok')
    expect(qq.migrationId).toBe('m-9')
    expect(qq.note).toBe('原位置的旧文件还在 C 盘，没省出空间')
    expect(store.freedBytes).toBe(300)
  })

  it('旧文件待清理的成功项不计入已腾出空间并如实说明', async () => {
    scanMock.recommended = [treeNode('C:\\qq', { sizeBytes: 500, matchedPreset: 'qq', autoMigrate: true })]
    const store = useHomeStore()
    await store.loadDrives()
    await store.startScan()
    mocks.startMigrate.mockResolvedValueOnce({ id: 'm-1', status: 'old_pending_delete' })

    await store.startMigrate()

    const qq = store.items[0]!
    expect(qq.status).toBe('ok')
    expect(qq.note).toBe('原位置的旧文件还在 C 盘，没省出空间')
    expect(store.freedBytes).toBe(0)
  })

  it('undo 部分失败后再次恢复只重试未还原项并最终回到 idle', async () => {
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()
    mocks.startRestore.mockRejectedValueOnce(new Error('store 错误: 磁盘只读'))
    await store.undo()
    expect(store.phase).toBe('done')
    expect(store.undoFailures).toHaveLength(1)
    expect(store.items.filter((i) => i.status === 'restored')).toHaveLength(1)

    await store.undo()
    expect(mocks.startRestore).toHaveBeenCalledTimes(3)
    expect(store.phase).toBe('idle')
    expect(store.statusMessage).toBe('已恢复原状')
  })

  it('undo 还原时 C 盘空间不足提示 C 盘空间不够', async () => {
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()
    mocks.startRestore.mockRejectedValueOnce(new Error('Win32 错误: 磁盘空间不足。 (os error 112)'))
    await store.undo()

    expect(store.undoFailures[0]).toContain('C 盘空间不够，没法把文件搬回来')
  })

  it('打开回收站失败时显示人话错误', async () => {
    const store = useHomeStore()
    mocks.openRecycleBin.mockRejectedValueOnce(new Error('Win32 错误: 打开回收站失败'))
    await store.openRecycleBin()
    expect(store.error).toBe('出了点问题，请再试一次')
  })

  it('startMigrate 抛错且无记录记失败，继续下一项', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.startMigrate.mockRejectedValueOnce(new Error('迁移失败: 目标盘空间不足'))

    await store.startMigrate()

    expect(store.items.find((i) => i.path === 'C:\\qq')!.status).toBe('failed')
    expect(store.items.find((i) => i.path === 'C:\\qq')!.reason).toBe('目标盘空间不够了，换一个盘或清理空间后再试')
    expect(store.items.find((i) => i.path === 'C:\\wechat')!.status).toBe('ok')
    expect(store.freedBytes).toBe(300)
  })

  it('存在待恢复任务时 needsRecovery 为 true', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.startMigrate.mockRejectedValueOnce(new Error('迁移失败: 建链失败'))
    mocks.getRecoveryAdvice.mockResolvedValue([['task-1', 'C:\\qq', 'D:/x']])

    await store.startMigrate()

    expect(store.needsRecovery).toBe(true)
  })

  it('停止搬家后当前项照常完成，剩余项标记为已取消', async () => {
    const store = useHomeStore()
    await ready(store)
    let resolveFirst: (value: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveFirst = resolve }))

    const pending = store.startMigrate()
    await flushPromises()
    await store.cancelMigrate()
    resolveFirst({ id: 'm-1', status: 'active' })
    await pending

    expect(mocks.cancelMigrate).toHaveBeenCalled()
    expect(store.items.find((i) => i.path === 'C:\\qq')!.status).toBe('ok')
    expect(store.items.find((i) => i.path === 'C:\\wechat')!.status).toBe('cancelled')
    expect(store.phase).toBe('done')
  })

  it('收到 vss-degraded 事件时置 vssDegraded', async () => {
    let degraded: (() => void) | null = null
    mocks.onVssDegraded.mockImplementation(async (cb: () => void) => { degraded = cb; return vi.fn() })
    mocks.startMigrate.mockImplementationOnce(async () => { degraded?.(); return { id: 'm-1', status: 'active' } })
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()

    expect(store.vssDegraded).toBe(true)
  })

  it('undo 逐个还原成功项，全部成功后回到 idle 并提示已恢复原状', async () => {
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()
    await store.undo()

    expect(mocks.startRestore).toHaveBeenCalledTimes(2)
    expect(mocks.startRestore).toHaveBeenNthCalledWith(1, expect.any(String), false)
    expect(store.phase).toBe('idle')
    expect(store.statusMessage).toBe('已恢复原状')
  })

  it('undo 部分失败记录 undoFailures 并留在完成页', async () => {
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()
    mocks.startRestore.mockRejectedValueOnce(new Error('store 错误: 迁移记录不存在'))
    await store.undo()

    expect(store.phase).toBe('done')
    expect(store.undoFailures).toHaveLength(1)
    expect(store.undoFailures[0]).toContain('找不到这条搬移记录，请到高级模式处理')
  })
})

describe('home store 次要项修复', () => {
  it('停止扫描立即回到 idle，不等后台扫描结束', async () => {
    let resolveScan: () => void = () => {}
    scanMock.scan.mockReturnValueOnce(new Promise<void>((resolve) => { resolveScan = resolve }))
    scanMock.recommended = [treeNode('C:\\wechat', { matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()

    const pending = store.startScan()
    await Promise.resolve()
    await store.cancelScan()
    expect(store.phase).toBe('idle')
    resolveScan()
    await pending
    expect(store.phase).toBe('idle')
    expect(store.items).toEqual([])
  })

  it('扫描结果返回后在读取配置期间取消，不会进入清单页', async () => {
    let resolveConfig: (cfg: Config) => void = () => {}
    mocks.getConfig.mockReset()
      .mockResolvedValueOnce(config())
      .mockReturnValueOnce(new Promise<Config>((resolve) => { resolveConfig = resolve }))
    scanMock.recommended = [treeNode('C:\\wechat', { matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()
    await store.loadDrives()

    const pending = store.startScan()
    await flushPromises()
    await store.cancelScan()
    resolveConfig(config())
    await pending

    expect(store.phase).toBe('idle')
    expect(store.items).toEqual([])
  })

  it('扫描进行中再点开始会复用进行中的扫描结果，不重复启动', async () => {
    scanMock.loading = true
    scanMock.recommended = [treeNode('C:\\wechat', { sizeBytes: 300, matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()

    const pending = store.startScan()
    await flushPromises()
    scanMock.loading = false
    await pending

    expect(scanMock.scan).not.toHaveBeenCalled()
    expect(store.phase).toBe('review')
    expect(store.items).toHaveLength(1)
  })

  it('复用进行中扫描期间取消，等待结束后仍在 idle', async () => {
    scanMock.loading = true
    scanMock.recommended = [treeNode('C:\\wechat', { matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()

    const pending = store.startScan()
    await flushPromises()
    await store.cancelScan()
    expect(store.phase).toBe('idle')
    scanMock.loading = false
    await pending
    expect(store.phase).toBe('idle')
    expect(store.items).toEqual([])
  })

  it('loadDrives 失败记录 driveError，成功读取后清空', async () => {
    mocks.listDrives.mockRejectedValueOnce(new Error('Win32 错误: 仅支持 Windows'))
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.driveError).toBe('出了点问题，请再试一次')
    expect(store.selectedDrive).toBeNull()

    await store.loadDrives()
    expect(store.driveError).toBeNull()
    expect(store.selectedDrive).toBe('D')
  })

  it('getConfig 读取失败时仍保留已读到的盘容量并退回剩余最大盘', async () => {
    mocks.getConfig.mockRejectedValueOnce(new Error('store 错误: 配置损坏'))
    const store = useHomeStore()
    await store.loadDrives()

    expect(store.cFreeBytes).toBe(132 * GB)
    expect(store.cTotalBytes).toBe(512 * GB)
    expect(store.driveError).toBe('出了点问题，请再试一次')
    expect(store.selectedDrive).toBe('E')
  })

  it('慢返回的 loadDrives 不会覆盖用户刚选好的目标盘', async () => {
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.selectedDrive).toBe('D')
    let resolveSlow: (list: DriveSpace[]) => void = () => {}
    mocks.listDrives.mockReturnValueOnce(new Promise((resolve) => { resolveSlow = resolve }))
    const slow = store.loadDrives()
    await flushPromises()
    await store.selectDrive('E')
    resolveSlow([
      drive('C', 132 * GB, { totalBytes: 512 * GB }),
      drive('D', 210 * GB),
      drive('E', 900 * GB),
    ])
    await slow

    expect(store.selectedDrive).toBe('E')
  })

  it('搬家与恢复原状期间暂停后台自动重扫，结束后恢复', async () => {
    scanMock.recommended = [treeNode('C:\\wechat', { sizeBytes: 300, matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()
    await store.loadDrives()
    await store.startScan()
    await store.startMigrate()
    expect(scanMock.setAutoRescanBlocked.mock.calls).toEqual([[true], [false]])

    scanMock.setAutoRescanBlocked.mockClear()
    await store.undo()
    expect(scanMock.setAutoRescanBlocked.mock.calls).toEqual([[true], [false]])
  })
})
