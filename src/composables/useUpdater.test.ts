import { afterEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  check: vi.fn(),
  message: vi.fn(),
  relaunch: vi.fn(),
  downloadAndInstall: vi.fn(),
}))

vi.mock('@tauri-apps/plugin-updater', () => ({ check: mocks.check }))
vi.mock('@tauri-apps/plugin-process', () => ({ relaunch: mocks.relaunch }))
vi.mock('./dialog', () => ({ message: mocks.message }))

import { acceptUpdate, checkForUpdates, dismissUpdate, retryUpdate, updateDialog } from './useUpdater'

function fakeUpdate() {
  return { version: '0.2.0', currentVersion: '0.1.0', downloadAndInstall: mocks.downloadAndInstall }
}

async function flushMicrotasks() {
  for (let i = 0; i < 6; i++) await Promise.resolve()
}

afterEach(() => {
  vi.clearAllMocks()
  updateDialog.value = null
})

describe('checkForUpdates', () => {
  it('无更新：静默模式不提示，手动模式提示已是最新', async () => {
    mocks.check.mockResolvedValue(null)
    await checkForUpdates(true)
    expect(mocks.message).not.toHaveBeenCalled()
    await checkForUpdates(false)
    expect(mocks.message).toHaveBeenCalledWith('当前已是最新版本。', expect.objectContaining({ title: '检查更新', kind: 'success' }))
  })

  it('有更新：弹出更新确认框，同意后下载安装并重启', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    mocks.downloadAndInstall.mockResolvedValue(undefined)
    const flow = checkForUpdates(false)
    await flushMicrotasks()
    expect(updateDialog.value).toMatchObject({ phase: 'prompt', version: '0.2.0', currentVersion: '0.1.0' })
    acceptUpdate()
    await flow
    expect(mocks.downloadAndInstall).toHaveBeenCalledTimes(1)
    expect(mocks.relaunch).toHaveBeenCalledTimes(1)
    expect(updateDialog.value).toBeNull()
  })

  it('有更新但用户点稍后：不下载', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    const flow = checkForUpdates(false)
    await flushMicrotasks()
    expect(updateDialog.value?.phase).toBe('prompt')
    dismissUpdate()
    await flow
    expect(updateDialog.value).toBeNull()
    expect(mocks.downloadAndInstall).not.toHaveBeenCalled()
  })

  it('静默模式发现新版本同样弹出更新确认框', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    const flow = checkForUpdates(true)
    await flushMicrotasks()
    expect(updateDialog.value?.phase).toBe('prompt')
    dismissUpdate()
    await flow
    expect(mocks.message).not.toHaveBeenCalled()
  })

  it('检查失败：静默模式吞掉，手动模式弹出错误提示', async () => {
    mocks.check.mockRejectedValue(new Error('网络错误'))
    await checkForUpdates(true)
    expect(mocks.message).not.toHaveBeenCalled()
    await checkForUpdates(false)
    expect(mocks.message).toHaveBeenCalledWith('检查更新失败：网络错误', expect.objectContaining({ title: '检查更新失败', kind: 'error' }))
  })

  it('下载进度事件更新已下载字节与百分比，安装中不可关闭', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    let progress: ((event: unknown) => void) | undefined
    let finish: () => void = () => {}
    mocks.downloadAndInstall.mockImplementation((cb: (event: unknown) => void) => {
      progress = cb
      return new Promise<void>((resolve) => { finish = resolve })
    })
    const flow = checkForUpdates(false)
    await flushMicrotasks()
    acceptUpdate()
    await flushMicrotasks()
    expect(progress).toBeDefined()
    expect(updateDialog.value?.phase).toBe('downloading')

    progress!({ event: 'Started', data: { contentLength: 200 } })
    progress!({ event: 'Progress', data: { chunkLength: 50 } })
    expect(updateDialog.value).toMatchObject({ downloadedBytes: 50, totalBytes: 200, percent: 25 })

    progress!({ event: 'Finished' })
    expect(updateDialog.value?.phase).toBe('installing')
    dismissUpdate()
    expect(updateDialog.value?.phase).toBe('installing')

    finish()
    await flow
    expect(mocks.relaunch).toHaveBeenCalledTimes(1)
    expect(updateDialog.value).toBeNull()
  })

  it('总大小未知时百分比为 null', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    let progress: ((event: unknown) => void) | undefined
    let finish: () => void = () => {}
    mocks.downloadAndInstall.mockImplementation((cb: (event: unknown) => void) => {
      progress = cb
      return new Promise<void>((resolve) => { finish = resolve })
    })
    const flow = checkForUpdates(false)
    await flushMicrotasks()
    acceptUpdate()
    await flushMicrotasks()
    progress!({ event: 'Started', data: {} })
    progress!({ event: 'Progress', data: { chunkLength: 50 } })
    expect(updateDialog.value).toMatchObject({ downloadedBytes: 50, totalBytes: null, percent: null })
    finish()
    await flow
  })

  it('下载失败进入错误状态，重试成功后重启', async () => {
    mocks.check.mockResolvedValue(fakeUpdate())
    mocks.downloadAndInstall.mockRejectedValueOnce(new Error('网络断开')).mockResolvedValueOnce(undefined)
    const flow = checkForUpdates(false)
    await flushMicrotasks()
    acceptUpdate()
    await flow
    expect(updateDialog.value).toMatchObject({ phase: 'error', error: '网络断开' })
    expect(mocks.relaunch).not.toHaveBeenCalled()

    retryUpdate()
    await flushMicrotasks()
    expect(mocks.downloadAndInstall).toHaveBeenCalledTimes(2)
    expect(mocks.relaunch).toHaveBeenCalledTimes(1)
    expect(updateDialog.value).toBeNull()
  })
})
