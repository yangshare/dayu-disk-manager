// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useHomeStore } from './home'
import type { Config, DriveSpace, TreeNode } from '../ipc/types'

const scanMock = vi.hoisted(() => ({
  loading: false,
  error: null as string | null,
  recommended: [] as TreeNode[],
  scan: vi.fn(),
  cancelScan: vi.fn(),
}))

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
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onVssDegraded: mocks.onVssDegraded,
}))
vi.mock('./scan', () => ({ useScanStore: () => scanMock }))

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
    scanMock.error = 'Win32 错误: 拒绝访问 (os error 5)'
    const store = useHomeStore()
    await store.startScan()

    expect(store.phase).toBe('idle')
    expect(store.error).toBe('出了点问题，可以到高级模式查看详情')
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
    expect(store.error).toBe('出了点问题，可以到高级模式查看详情')
  })
})
