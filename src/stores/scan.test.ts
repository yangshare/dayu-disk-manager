// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { setAutoRescanBlocked, useScanStore } from './scan'
import type {
  ChildPage, ScanDriveResult, ScanInvalidatedEvent, ScanPatchedEvent, ScanSnapshot, TreeNode,
} from '../ipc/types'

const mocks = vi.hoisted(() => ({
  scanDrive: vi.fn(),
  expandNode: vi.fn(),
  revealNode: vi.fn(),
  listRecommended: vi.fn(),
  cancelScan: vi.fn(),
  onProgress: vi.fn(),
  onScanProgress: vi.fn(),
  onScanInvalidated: vi.fn(),
  onScanPatched: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({ ipc: mocks }))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onScanProgress: mocks.onScanProgress,
  onScanInvalidated: mocks.onScanInvalidated,
  onScanPatched: mocks.onScanPatched,
}))

function node(path: string, depth = 0): TreeNode {
  return {
    path,
    displayName: path.split('\\').filter(Boolean).pop() ?? path,
    sizeBytes: 100,
    linkedTargetSizeBytes: null,
    fileCount: 1,
    dirCount: 1,
    depth,
    isReparse: false,
    reparseTag: null,
    isJunction: false,
    accessState: 'accessible',
    matchedPreset: null,
    category: null,
    autoMigrate: false,
    scanStatus: null,
    migrationId: null,
    childCount: 1,
    filteredChildCount: 1,
  }
}

function snapshot(id: string, source: 'mft' | 'filesystem' = 'mft', roots = [node('C:\\root')]): ScanSnapshot {
  return {
    scanId: id,
    source,
    roots,
    filteredRootCount: roots.length,
    rootFileSummary: {
      directFileSizeBytes: 5,
      directFileCount: 1,
      systemMetadataSizeBytes: source === 'mft' ? 2 : null,
      totalKnownSizeBytes: 7,
      incomplete: source === 'filesystem',
    },
    diagnostics: {
      scannedRecords: 2,
      scannedDirs: 1,
      scannedFiles: 1,
      skippedRecords: 0,
      orphanEntries: 0,
      hardLinkEntries: 0,
      unresolvedExtensions: 0,
    },
  }
}

function complete(id: string, source: 'mft' | 'filesystem' = 'mft'): ScanDriveResult {
  return { kind: 'complete', snapshot: snapshot(id, source) }
}

function page(items: TreeNode[], nextOffset: number | null): ChildPage {
  return { items, total: items.length + (nextOffset === null ? 0 : 1), nextOffset }
}

let invalidationHandler: ((event: ScanInvalidatedEvent) => void) | undefined
let patchedHandler: ((event: ScanPatchedEvent) => void) | undefined

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  mocks.scanDrive.mockReset().mockResolvedValue(complete('scan-1'))
  mocks.expandNode.mockReset().mockResolvedValue(page([], null))
  mocks.revealNode.mockReset().mockResolvedValue([])
  mocks.listRecommended.mockReset().mockResolvedValue([])
  mocks.cancelScan.mockReset().mockResolvedValue(true)
  mocks.onScanProgress.mockResolvedValue(vi.fn())
  mocks.onScanInvalidated.mockImplementation(async (handler: (event: ScanInvalidatedEvent) => void) => {
    invalidationHandler = handler
    return vi.fn()
  })
  mocks.onScanPatched.mockImplementation(async (handler: (event: ScanPatchedEvent) => void) => {
    patchedHandler = handler
    return vi.fn()
  })
  invalidationHandler = undefined
  patchedHandler = undefined
  setAutoRescanBlocked(false)
  vi.stubGlobal('confirm', vi.fn(() => true))
})

describe('scan 状态机', () => {
  it('完成扫描后发布树、根汇总与 scan id', async () => {
    const store = useScanStore()
    await store.scan('mft')

    expect(mocks.scanDrive).toHaveBeenCalledWith('mft')
    expect(store.scanId).toBe('scan-1')
    expect(store.roots).toHaveLength(1)
    expect(store.rootFileSummary?.directFileCount).toBe(1)
    expect(store.loading).toBe(false)
  })

  it('扫描开始时记录开始时间，结束后仍保留', async () => {
    let resolveScan: (value: ScanDriveResult) => void = () => {}
    mocks.scanDrive.mockReturnValueOnce(new Promise<ScanDriveResult>((resolve) => { resolveScan = resolve }))
    const store = useScanStore()

    const pending = store.scan('mft')
    expect(store.loading).toBe(true)
    expect(typeof store.scanStartedAt).toBe('number')

    await new Promise((resolve) => setTimeout(resolve, 0))
    resolveScan(complete('scan-2'))
    await pending

    expect(store.loading).toBe(false)
    expect(typeof store.scanStartedAt).toBe('number')
  })

  it('收到 needs_elevation 时不弹窗不重启，静默降级 filesystem 完成扫描', async () => {
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({ kind: 'needs_elevation' })
      .mockResolvedValueOnce(complete('fs', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto')

    expect(mocks.scanDrive).toHaveBeenCalledTimes(2)
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(1, 'auto')
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(store.source).toBe('filesystem')
    expect(store.scanId).toBe('fs')
    expect(store.loading).toBe(false)
    expect(store.error).toBe(null)
  })

  it('连续返回 needs_elevation 时也只按 filesystem 降级而不进入重启循环', async () => {
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({ kind: 'needs_elevation' })
      .mockResolvedValueOnce({ kind: 'needs_elevation' })
      .mockResolvedValueOnce(complete('fs-retry', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto')

    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(3, 'filesystem')
    expect(store.source).toBe('filesystem')
    expect(store.scanId).toBe('fs-retry')
  })

  it('接受快速扫描失败降级后实际调用 filesystem', async () => {
    mocks.scanDrive.mockResolvedValueOnce({
      kind: 'fast_scan_unavailable',
      reason: { kind: 'unsupported_filesystem', actual: 'fat32' },
    }).mockResolvedValueOnce(complete('fs', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto')

    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(store.source).toBe('filesystem')
  })

  it('拒绝快速扫描失败降级时保留旧快照', async () => {
    const store = useScanStore()
    await store.scan('mft')
    const oldRoots = store.roots
    vi.stubGlobal('confirm', vi.fn(() => false))
    mocks.scanDrive.mockResolvedValueOnce({
      kind: 'fast_scan_unavailable',
      reason: { kind: 'root_record_missing' },
    })

    await store.scan('auto')

    expect(store.roots).toBe(oldRoots)
    expect(store.scanId).toBe('scan-1')
    expect(store.error).toContain('根目录记录缺失')
  })

  it('silentFallback 时快速扫描失败直接改用 filesystem，不弹确认框', async () => {
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({
        kind: 'fast_scan_unavailable',
        reason: { kind: 'unsupported_filesystem', actual: 'fat32' },
      })
      .mockResolvedValueOnce(complete('fs', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto', { silentFallback: true })

    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(store.source).toBe('filesystem')
    expect(store.loading).toBe(false)
  })
})

describe('失效与异步分页', () => {
  it('全局 MFT 失效清缓存并只自动重扫一次', async () => {
    const store = useScanStore()
    await store.scan('mft')
    expect(invalidationHandler).toBeDefined()
    mocks.scanDrive.mockResolvedValueOnce(complete('rescanned'))

    invalidationHandler!({ reason: 'migrated', autoRescan: true })
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(mocks.scanDrive).toHaveBeenCalledTimes(2)
    expect(mocks.scanDrive).toHaveBeenLastCalledWith('mft')
    expect(store.scanId).toBe('rescanned')
    expect(store.invalidated).toBe(false)
  })

  it('自动重扫遇到快速扫描不可用时静默降级，不弹技术确认框', async () => {
    const store = useScanStore()
    await store.scan('mft')
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({
        kind: 'fast_scan_unavailable',
        reason: { kind: 'unsupported_filesystem', actual: 'fat32' },
      })
      .mockResolvedValueOnce(complete('fs', 'filesystem'))

    invalidationHandler!({ reason: 'migrated', autoRescan: true })
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(1, 'mft')
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(store.source).toBe('filesystem')
  })

  it('暂停后台自动重扫时延后到解除后补扫', async () => {
    setAutoRescanBlocked(true)
    const store = useScanStore()
    await store.scan('mft')
    mocks.scanDrive.mockClear()
    mocks.scanDrive.mockResolvedValueOnce(complete('rescanned'))

    invalidationHandler!({ reason: 'migrated', autoRescan: true })
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(mocks.scanDrive).not.toHaveBeenCalled()

    setAutoRescanBlocked(false)
    await new Promise((resolve) => setTimeout(resolve, 0))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(mocks.scanDrive).toHaveBeenCalledWith('mft')
    expect(store.scanId).toBe('rescanned')
  })

  it('filesystem 失效不自动重扫且进入 invalidated 空态', async () => {
    const store = useScanStore()
    await store.scan('filesystem')
    invalidationHandler!({ reason: 'restored', autoRescan: false })
    await Promise.resolve()

    expect(mocks.scanDrive).toHaveBeenCalledTimes(1)
    expect(store.invalidated).toBe(true)
    expect(store.roots).toEqual([])
    expect(store.scanId).toBe(null)
  })

  it('旧分页响应在 scan id 变化后不能写入新快照', async () => {
    const store = useScanStore()
    await store.scan('mft')
    let resolvePage: (value: ChildPage) => void = () => {}
    mocks.expandNode.mockReturnValueOnce(new Promise<ChildPage>((resolve) => { resolvePage = resolve }))
    const pending = store.toggleNode('C:\\root')
    mocks.scanDrive.mockResolvedValueOnce(complete('new-scan', 'filesystem'))
    await store.scan('filesystem')
    resolvePage(page([node('C:\\root\\old')], null))
    await pending

    expect(store.scanId).toBe('new-scan')
    expect(store.pages).toEqual({})
  })

  it('StaleScan 统一清空快照并标记 invalidated', async () => {
    const store = useScanStore()
    await store.scan('mft')
    mocks.expandNode.mockRejectedValueOnce('stale_scan')

    await store.toggleNode('C:\\root')

    expect(store.scanId).toBe(null)
    expect(store.roots).toEqual([])
    expect(store.invalidated).toBe(true)
  })

  it('追加页按路径去重并防止同一 offset 并发请求', async () => {
    const store = useScanStore()
    const child = node('C:\\root\\child', 1)
    const duplicate = node('C:\\root\\child', 1)
    mocks.expandNode.mockResolvedValueOnce(page([child], 1))
    await store.scan('mft')
    await store.toggleNode('C:\\root')

    let resolveMore: (value: ChildPage) => void = () => {}
    mocks.expandNode.mockReturnValueOnce(new Promise<ChildPage>((resolve) => { resolveMore = resolve }))
    const first = store.loadMore('C:\\root')
    const second = store.loadMore('C:\\root')
    resolveMore(page([duplicate, node('C:\\root\\second', 1)], null))
    await Promise.all([first, second])

    expect(mocks.expandNode).toHaveBeenCalledTimes(2)
    expect(store.pages['C:\\root']?.items.map((item) => item.path)).toEqual([
      'C:\\root\\child', 'C:\\root\\second',
    ])
  })

  it('reveal 追加祖先分页时不制造重复节点', async () => {
    const store = useScanStore()
    await store.scan('mft')
    const child = node('C:\\root\\child', 1)
    mocks.revealNode.mockResolvedValueOnce([
      { parentPath: 'C:\\', page: page([node('C:\\root')], null) },
      { parentPath: 'C:\\root', page: page([child, child], null) },
    ])

    await store.reveal('C:\\root\\child')

    expect(store.pages['C:\\root']?.items).toHaveLength(1)
    expect(store.expandedKeys.has('C:\\root')).toBe(true)
    expect(store.highlightedPath).toBe('C:\\root\\child')
  })

  it('迁移补丁事件局部更新快照与分页缓存且不触发重扫', async () => {
    const root = {
      ...node('C:\\A', 0), sizeBytes: 1000, childCount: 2, fileCount: 10, dirCount: 3,
    }
    mocks.scanDrive.mockResolvedValueOnce({
      kind: 'complete', snapshot: snapshot('scan-1', 'mft', [root]),
    })
    const store = useScanStore()
    await store.scan('mft')
    expect(patchedHandler).toBeDefined()

    const s = {
      ...node('C:\\A\\S', 1), sizeBytes: 600, childCount: 1, fileCount: 6, dirCount: 2,
      matchedPreset: 'p1',
    }
    const b = {
      ...node('C:\\A\\B', 1), sizeBytes: 400, childCount: 0, fileCount: 4, dirCount: 1,
    }
    mocks.expandNode.mockResolvedValueOnce(page([s, b], null))
    await store.toggleNode('C:\\A')
    mocks.expandNode.mockResolvedValueOnce(page([
      { ...node('C:\\A\\S\\Deep', 2), sizeBytes: 100, childCount: 0 },
    ], null))
    await store.toggleNode('C:\\A\\S')
    store.highlightedPath = 'C:\\A\\S\\Deep'

    const migratedS = {
      ...s,
      sizeBytes: 0, linkedTargetSizeBytes: 600, fileCount: 0, dirCount: 1,
      isReparse: true, reparseTag: 0xA0000003, isJunction: true,
      scanStatus: 'migrated' as const, migrationId: 'm1',
      childCount: 0, filteredChildCount: 0,
    }
    const updatedA = {
      ...root, sizeBytes: 400, fileCount: 4, dirCount: 2,
      scanStatus: 'contains_migrated' as const,
    }
    patchedHandler!({
      scanId: 'scan-1',
      roots: [updatedA],
      updatedNodes: [migratedS, updatedA],
      recommended: [b],
      removedPrefix: 'C:\\A\\S',
    })

    expect(mocks.scanDrive).toHaveBeenCalledTimes(1)
    expect(store.loading).toBe(false)
    expect(store.roots[0]?.sizeBytes).toBe(400)
    expect(store.roots[0]?.scanStatus).toBe('contains_migrated')
    expect(store.pages['C:\\A']?.items.map((item) => item.path)).toEqual([
      'C:\\A\\S', 'C:\\A\\B',
    ])
    expect(store.pages['C:\\A']?.items[0]?.scanStatus).toBe('migrated')
    expect(store.pages['C:\\A\\S']).toBeUndefined()
    expect(store.expandedKeys.has('C:\\A')).toBe(true)
    expect(store.expandedKeys.has('C:\\A\\S')).toBe(false)
    expect(store.recommended).toEqual([b])
    expect(store.highlightedPath).toBe(null)
  })

  it('补丁事件忽略旧 scanId 或后台重扫中的事件', async () => {
    const store = useScanStore()
    await store.scan('mft')
    const oldRoots = store.roots

    patchedHandler!({
      scanId: 'other', roots: [], updatedNodes: [], recommended: [], removedPrefix: 'C:\\root',
    })
    expect(store.roots).toBe(oldRoots)

    let resolveScan: (value: ScanDriveResult) => void = () => {}
    mocks.scanDrive.mockReturnValueOnce(new Promise<ScanDriveResult>((resolve) => {
      resolveScan = resolve
    }))
    const scanning = store.scan('mft')
    await new Promise((resolve) => setTimeout(resolve, 0))
    patchedHandler!({
      scanId: 'scan-1', roots: [], updatedNodes: [], recommended: [], removedPrefix: 'C:\\root',
    })
    expect(store.loading).toBe(true)
    expect(store.roots).toBe(oldRoots)

    resolveScan(complete('scan-2'))
    await scanning
    expect(store.scanId).toBe('scan-2')
  })
})
