// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import type { Config, DriveSpace, ScanDriveResult, ScanSnapshot, TreeNode } from '../ipc/types'

const mocks = vi.hoisted(() => ({
  listDrives: vi.fn(), getConfig: vi.fn(), saveConfig: vi.fn(),
  scanDrive: vi.fn(), listRecommended: vi.fn(), cancelScan: vi.fn(),
  precheckMigrate: vi.fn(), startMigrate: vi.fn(), cancelMigrate: vi.fn(),
  listLinks: vi.fn(), startRestore: vi.fn(), getRecoveryAdvice: vi.fn(),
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
  })

  it('扫描中显示人话文案、已用时与停止按钮，确认后回到空闲页', async () => {
    let resolveScan: (v: ScanDriveResult) => void = () => {}
    mocks.scanDrive.mockReturnValueOnce(new Promise((resolve) => { resolveScan = resolve }))
    mocks.ask.mockResolvedValueOnce(true)
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('正在看看 C 盘里哪些东西可以搬走')
    expect(wrapper.text()).toContain('已用时')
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
    expect(wrapper.text()).toContain('没有找到可以搬去的其他盘')
    expect(wrapper.get('[data-testid="home-migrate"]').attributes('disabled')).toBeDefined()
  })
})
