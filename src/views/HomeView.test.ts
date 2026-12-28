// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import type { Config, DriveSpace, ScanDriveResult, ScanSnapshot, TreeNode } from '../ipc/types'

const mocks = vi.hoisted(() => ({
  listDrives: vi.fn(), getConfig: vi.fn(), saveConfig: vi.fn(),
  scanDrive: vi.fn(), listRecommended: vi.fn(), cancelScan: vi.fn(),
  precheckMigrate: vi.fn(), startMigrate: vi.fn(), cancelMigrate: vi.fn(),
  listLinks: vi.fn(), startRestore: vi.fn(), getRecoveryAdvice: vi.fn(), openRecycleBin: vi.fn(),
  onProgress: vi.fn(), onVssDegraded: vi.fn(),
  onScanProgress: vi.fn(), onScanInvalidated: vi.fn(), onScanPatched: vi.fn(),
  ask: vi.fn(), push: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    listDrives: mocks.listDrives, getConfig: mocks.getConfig, saveConfig: mocks.saveConfig,
    scanDrive: mocks.scanDrive, listRecommended: mocks.listRecommended, cancelScan: mocks.cancelScan,
    precheckMigrate: mocks.precheckMigrate, startMigrate: mocks.startMigrate, cancelMigrate: mocks.cancelMigrate,
    listLinks: mocks.listLinks, startRestore: mocks.startRestore, getRecoveryAdvice: mocks.getRecoveryAdvice,
    openRecycleBin: mocks.openRecycleBin,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress, onVssDegraded: mocks.onVssDegraded,
  onScanProgress: mocks.onScanProgress, onScanInvalidated: mocks.onScanInvalidated, onScanPatched: mocks.onScanPatched,
}))
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: mocks.ask }))
vi.mock('vue-router', () => ({ useRouter: () => ({ push: mocks.push }) }))

import HomeView from './HomeView.vue'
import { advancedMode } from '../composables/advancedMode'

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

function config(): Config {
  return {
    schemaVersion: 1, repository: 'D:/Migrated', scan: { minSizeMb: 500, excludePaths: [] },
    presets: [
      { id: 'wechat', name: '微信文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'wechat' },
      { id: 'qq', name: 'QQ 文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'qq' },
    ],
  }
}

const snapshot: ScanSnapshot = {
  scanId: 's1', source: 'mft', roots: [], filteredRootCount: 0,
  rootFileSummary: { directFileSizeBytes: 0, directFileCount: 0, systemMetadataSizeBytes: null, totalKnownSizeBytes: 0, incomplete: false },
  diagnostics: { scannedRecords: 0, scannedDirs: 0, scannedFiles: 0, skippedRecords: 0, orphanEntries: 0, hardLinkEntries: 0, unresolvedExtensions: 0 },
}

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  advancedMode.value = false
  mocks.listDrives.mockReset().mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB }), drive('D', 210 * GB)])
  mocks.getConfig.mockReset().mockResolvedValue(config())
  mocks.saveConfig.mockReset().mockResolvedValue(undefined)
  mocks.scanDrive.mockReset().mockResolvedValue({ kind: 'complete', snapshot } as ScanDriveResult)
  mocks.listRecommended.mockReset().mockResolvedValue([
    treeNode('C:\\Users\\x\\Documents\\WeChat Files', { sizeBytes: 32 * GB, matchedPreset: 'wechat', autoMigrate: true }),
    treeNode('C:\\Users\\x\\Documents\\Tencent Files', { sizeBytes: 8 * GB, matchedPreset: 'qq', autoMigrate: true }),
  ])
  mocks.cancelScan.mockReset().mockResolvedValue(true)
  mocks.precheckMigrate.mockReset().mockResolvedValue({ ok: true, warnings: [], blockers: [], sourceSizeBytes: 1024, targetFreeBytes: 1e9, vssAvailable: true })
  mocks.startMigrate.mockReset().mockResolvedValue({ id: 'm-1', status: 'active' })
  mocks.cancelMigrate.mockReset().mockResolvedValue(true)
  mocks.listLinks.mockReset().mockResolvedValue([])
  mocks.startRestore.mockReset().mockResolvedValue(true)
  mocks.getRecoveryAdvice.mockReset().mockResolvedValue([])
  mocks.openRecycleBin.mockReset().mockResolvedValue(undefined)
  for (const fn of [mocks.onProgress, mocks.onVssDegraded, mocks.onScanProgress, mocks.onScanInvalidated, mocks.onScanPatched]) {
    fn.mockReset().mockResolvedValue(vi.fn())
  }
  mocks.ask.mockReset().mockResolvedValue(false)
})

describe('HomeView 首页与清单', () => {
  it('空闲页显示 C 盘容量、主按钮与授权说明', async () => {
    const wrapper = mount(HomeView)
    await flushPromises()
    expect(wrapper.text()).toContain('C 盘已用 380.0 GB / 共 512.0 GB，只剩 132.0 GB')
    expect(wrapper.get('[data-testid="home-start"]').text()).toContain('一键给 C 盘腾空间')
    expect(wrapper.get('[data-testid="home-uac-hint"]').text()).toContain('如果 Windows 弹出授权提示')
  })

  it('读不到盘信息时不白屏并显示占位文案', async () => {
    mocks.listDrives.mockRejectedValue(new Error('Win32 错误: 仅支持 Windows'))
    const wrapper = mount(HomeView)
    await flushPromises()
    expect(wrapper.text()).toContain('暂时读不到 C 盘信息')
    expect(wrapper.find('[data-testid="home-start"]').exists()).toBe(true)
  })

  it('点开始扫描后显示可搬清单、目标盘与搬家按钮', async () => {
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()

    expect(mocks.scanDrive).toHaveBeenCalledWith('auto')
    const text = wrapper.text()
    expect(text).toContain('发现 2 个可以搬走的目录，共 40.0 GB')
    expect(text).toContain('微信文件')
    expect(text).toContain('32.0 GB')
    expect(text).toContain('搬走后聊天记录照常能看')
    expect((wrapper.get('[data-testid="home-target"]').element as HTMLSelectElement).value).toBe('D')
    expect(wrapper.get('[data-testid="home-migrate"]').text()).toContain('一键搬家，腾出 40.0 GB')
  })

  it('取消勾选后搬家按钮显示新的总大小', async () => {
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    await wrapper.findAll('[data-testid="home-item"] input[type="checkbox"]')[0]!.setValue(false)
    expect(wrapper.get('[data-testid="home-migrate"]').text()).toContain('腾出 8.0 GB')
    expect(wrapper.text()).toContain('发现 2 个可以搬走的目录，共 40.0 GB')
  })

  it('停止扫描进行中禁用停止按钮', async () => {
    let resolveScan: (v: ScanDriveResult) => void = () => {}
    mocks.scanDrive.mockReturnValueOnce(new Promise((resolve) => { resolveScan = resolve }))
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    const { useScanStore } = await import('../stores/scan')
    useScanStore().cancelling = true
    await flushPromises()
    expect(wrapper.get('[data-testid="home-scan-cancel"]').attributes('disabled')).toBeDefined()
    resolveScan({ kind: 'complete', snapshot })
    await flushPromises()
  })

  it('盘信息读取失败时点重试只重新读取盘信息，不启动扫描', async () => {
    mocks.listDrives.mockRejectedValueOnce(new Error('Win32 错误: 仅支持 Windows'))
    const wrapper = mount(HomeView)
    await flushPromises()
    expect(wrapper.text()).toContain('暂时读不到 C 盘信息')
    await wrapper.get('[data-testid="home-retry"]').trigger('click')
    await flushPromises()
    expect(mocks.scanDrive).not.toHaveBeenCalled()
    expect(wrapper.text()).toContain('C 盘已用 380.0 GB / 共 512.0 GB，只剩 132.0 GB')
  })

  it('扫描中显示实时扫描活动、进度条与停止按钮，确认后回到空闲页', async () => {
    let resolveScan: (v: ScanDriveResult) => void = () => {}
    mocks.scanDrive.mockReturnValueOnce(new Promise((resolve) => { resolveScan = resolve }))
    mocks.ask.mockResolvedValueOnce(true)
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('正在看看 C 盘里哪些东西可以搬走')
    expect(wrapper.text()).not.toContain('已用时')
    expect(wrapper.get('[data-testid="home-scan-activity"]').text()).toContain('正在准备开始查看')
    const progressBar = wrapper.get('[data-testid="home-scan-progress"]')
    expect(progressBar.classes()).not.toContain('determinate')

    const { useScanStore } = await import('../stores/scan')
    useScanStore().progress = {
      scannedRecords: 500, scannedDirs: 0, scannedFiles: 0,
      estimatedRecordSlots: 1000, currentPhase: 'reading_mft',
    }
    await flushPromises()
    expect(wrapper.get('[data-testid="home-scan-activity"]').text()).toContain('500 / 1,000')
    expect(progressBar.classes()).toContain('determinate')
    expect(progressBar.attributes('aria-valuenow')).toBe('50')

    useScanStore().progress = {
      scannedRecords: 1000, scannedDirs: 3200, scannedFiles: 9000,
      estimatedRecordSlots: 1000, currentPhase: 'annotating',
    }
    await flushPromises()
    const activity = wrapper.get('[data-testid="home-scan-activity"]').text()
    expect(activity).toContain('3,200')
    expect(activity).toContain('9,000')
    expect(activity).not.toMatch(/MFT|NTFS|VSS/)
    expect(progressBar.classes()).not.toContain('determinate')

    await wrapper.get('[data-testid="home-scan-cancel"]').trigger('click')
    await flushPromises()
    expect(mocks.ask).toHaveBeenCalled()
    resolveScan({ kind: 'complete', snapshot })
    await flushPromises()
    expect(wrapper.find('[data-testid="home-idle"]').exists()).toBe(true)
  })

  it('没有可搬目录时显示空状态与高级模式入口', async () => {
    mocks.listRecommended.mockResolvedValue([])
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('没有找到可以一键搬走的目录')
    expect(wrapper.find('[data-testid="home-migrate"]').exists()).toBe(false)
    await wrapper.get('[data-testid="home-go-advanced"]').trigger('click')
    expect(advancedMode.value).toBe(true)
    expect(mocks.push).toHaveBeenCalledWith('/scan')
  })

  it('没有合格目标盘时提示并禁用一键搬家', async () => {
    mocks.listDrives.mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB })])
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('没有找到可以搬去的其他硬盘分区')
    expect(wrapper.get('[data-testid="home-migrate"]').attributes('disabled')).toBeDefined()
  })

  it('读不到磁盘列表时清单页提供重试读取磁盘', async () => {
    mocks.listDrives.mockResolvedValueOnce([]).mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB }), drive('D', 210 * GB)])
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('暂时读不到磁盘信息')
    await wrapper.get('[data-testid="home-retry-drives"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).not.toContain('暂时读不到磁盘信息')
    expect((wrapper.get('[data-testid="home-target"]').element as HTMLSelectElement).value).toBe('D')
  })

  it('切换目标盘保存失败时显示人话错误并回滚选中', async () => {
    mocks.listDrives.mockResolvedValue([
      drive('C', 132 * GB, { totalBytes: 512 * GB }),
      drive('D', 210 * GB),
      drive('E', 900 * GB),
    ])
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    mocks.saveConfig.mockRejectedValueOnce(new Error('store 错误: 磁盘只读'))
    await wrapper.get('[data-testid="home-target"]').setValue('E')
    await flushPromises()
    expect(wrapper.text()).toContain('出了点问题，请再试一次')
    expect((wrapper.get('[data-testid="home-target"]').element as HTMLSelectElement).value).toBe('D')
  })
})

describe('HomeView 搬家、完成与恢复原状', () => {
  async function toReview() {
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    return wrapper
  }

  it('搬家进行中显示第几个、四步进度与停止按钮', async () => {
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    const text = wrapper.text()
    expect(text).toContain('正在搬家：第 1/2 个 · 微信文件')
    expect(text).toContain('检查能不能搬')
    expect(text).toContain('复制文件')
    expect(text).toContain('检查复制结果')
    expect(wrapper.find('[data-testid="home-cancel"]').exists()).toBe(true)

    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
    await flushPromises()
    expect(wrapper.find('[data-testid="home-done"]').exists()).toBe(true)
  })

  it('显示进度事件里的百分比与已处理大小', async () => {
    let progressHandler: ((event: { taskId: string; stage: string; percent: number; message: string; transfer?: { phase: string; completedBytes: number; totalBytes: number; completedFiles: number; totalFiles: number } }) => void) | null = null
    mocks.onProgress.mockImplementation(async (cb: typeof progressHandler) => { progressHandler = cb; return vi.fn() })
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    const calls = mocks.startMigrate.mock.calls
    const migrationId = calls[calls.length - 1]![0] as string
    progressHandler!({
      taskId: `task-${migrationId}`, stage: 'copying', percent: 40, message: '复制中',
      transfer: { phase: 'copying', completedBytes: 10 * GB, totalBytes: 32 * GB, completedFiles: 10, totalFiles: 32 },
    })
    await flushPromises()
    expect(wrapper.text()).toContain('40%')
    expect(wrapper.text()).toContain('10.0 GB / 32.0 GB')

    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
  })

  it('完成后显示已搬到新盘、C 盘剩余、回收站指引与恢复按钮', async () => {
    mocks.ask.mockResolvedValueOnce(true)
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('已搬到新盘 40.0 GB')
    expect(wrapper.text()).toContain('C 盘现在剩 132.0 GB')
    expect(wrapper.text()).toContain('回收站')
    expect(wrapper.text()).toContain('清空回收站')
    await wrapper.get('[data-testid="home-open-recycle"]').trigger('click')
    await flushPromises()
    expect(mocks.openRecycleBin).toHaveBeenCalledTimes(1)
    await wrapper.get('[data-testid="home-undo"]').trigger('click')
    await flushPromises()
    expect(mocks.ask).toHaveBeenCalledWith('确定把刚搬走的目录搬回原来的位置吗？', expect.objectContaining({ title: '恢复原状' }))
    expect(mocks.startRestore).toHaveBeenCalledTimes(2)
  })

  it('C 盘实际多出空间时显示实际增加量而不是回收站指引', async () => {
    let calls = 0
    mocks.listDrives.mockImplementation(async () => {
      calls += 1
      return [
        drive('C', (calls === 1 ? 132 : 172) * GB, { totalBytes: 512 * GB }),
        drive('D', 210 * GB),
      ]
    })
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('C 盘已多出 40.0 GB')
    expect(wrapper.find('[data-testid="home-recycle-hint"]').exists()).toBe(false)
  })

  it('旧文件还留在 C 盘的目录如实提示并不计入已搬到新盘', async () => {
    mocks.startMigrate.mockResolvedValueOnce({ id: 'm-1', status: 'old_pending_delete' })
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('原位置的旧文件还在 C 盘，没省出空间')
    expect(wrapper.text()).toContain('已搬到新盘 8.0 GB')
    expect(wrapper.find('[data-testid="home-pending-cleanup"]').exists()).toBe(true)
  })

  it('读不到 C 盘剩余空间时完成页显示占位文案', async () => {
    mocks.listDrives.mockResolvedValue([drive('D', 210 * GB)])
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('暂时读不到 C 盘剩余空间')
  })

  it('恢复原状进行中禁用完成按钮', async () => {
    mocks.ask.mockResolvedValueOnce(true)
    mocks.startRestore.mockReturnValueOnce(new Promise(() => {}))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-testid="home-undo"]').trigger('click')
    await flushPromises()

    expect(wrapper.get('[data-testid="home-done"]').attributes('disabled')).toBeDefined()
  })

  it('统计阶段没有总大小时显示正在清点文件而不是 X / X', async () => {
    let progressHandler: ((event: { taskId: string; stage: string; percent: number; message: string; transfer?: { phase: string; completedBytes: number; totalBytes?: number; completedFiles: number; totalFiles?: number } }) => void) | null = null
    mocks.onProgress.mockImplementation(async (cb: typeof progressHandler) => { progressHandler = cb; return vi.fn() })
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    const calls = mocks.startMigrate.mock.calls
    const migrationId = calls[calls.length - 1]![0] as string
    progressHandler!({
      taskId: `task-${migrationId}`, stage: 'copying', percent: 0, message: '统计中',
      transfer: { phase: 'preparing', completedBytes: 12 * GB, completedFiles: 3 },
    })
    await flushPromises()
    expect(wrapper.text()).toContain('正在清点文件（已找到 12.0 GB）')
    expect(wrapper.text()).not.toContain('/ 12.0 GB')
    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
  })

  it('全部没搬成时不显示成功标记', async () => {
    mocks.precheckMigrate.mockResolvedValue({ ok: false, warnings: [], blockers: ['目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'], sourceSizeBytes: 1024, targetFreeBytes: 100, vssAvailable: true })
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('这次没有搬走目录')
    expect(wrapper.text()).not.toContain('✅')
  })

  it('首页各阶段不出现技术术语', async () => {
    const banned = ['VSS', 'MFT', 'NTFS', '软链接', '仓库', '预检', '阻断项']
    const wrapper = mount(HomeView)
    await flushPromises()
    const texts = [wrapper.text()]
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    texts.push(wrapper.text())
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    texts.push(wrapper.text())
    for (const text of texts) {
      for (const word of banned) expect(text).not.toContain(word)
    }
  })

  it('完成页列出没搬成的目录与人话原因', async () => {
    mocks.precheckMigrate.mockImplementation(async (path: string) => path.includes('WeChat')
      ? { ok: false, warnings: [], blockers: ['目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'], sourceSizeBytes: 32 * GB, targetFreeBytes: 12 * GB, vssAvailable: true }
      : { ok: true, warnings: [], blockers: [], sourceSizeBytes: 8 * GB, targetFreeBytes: 200 * GB, vssAvailable: true })
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('没搬成：微信文件')
    expect(wrapper.text()).toContain('目标盘空间不够了，换一个盘或清理空间后再试')
  })

  it('点完成回到空闲页', async () => {
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-testid="home-done"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="home-idle"]').exists()).toBe(true)
  })

  it('搬家途中卸载再挂载首页仍显示搬家进度', async () => {
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    wrapper.unmount()

    const remounted = mount(HomeView)
    await flushPromises()
    expect(remounted.text()).toContain('正在搬家：第 1/2 个')

    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
    await flushPromises()
  })
})
