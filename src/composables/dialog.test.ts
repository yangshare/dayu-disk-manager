import { afterEach, describe, expect, it } from 'vitest'
import { answerDialog, ask, currentDialog, message } from './dialog'

afterEach(() => {
  while (currentDialog.value) answerDialog(false)
})

describe('应用内对话框队列', () => {
  it('ask 展示确认框，确认返回 true，取消返回 false', async () => {
    const pending = ask('确定吗？', { title: '确认', okLabel: '确定', cancelLabel: '取消', kind: 'warning' })
    expect(currentDialog.value).toMatchObject({
      mode: 'ask',
      title: '确认',
      message: '确定吗？',
      okLabel: '确定',
      cancelLabel: '取消',
      kind: 'warning',
    })
    answerDialog(true)
    await expect(pending).resolves.toBe(true)
    expect(currentDialog.value).toBeNull()

    const rejected = ask('再确认一次')
    expect(currentDialog.value?.title).toBe('请确认')
    answerDialog(false)
    await expect(rejected).resolves.toBe(false)
  })

  it('message 只有单个按钮，关闭后返回 void', async () => {
    const pending = message('当前已是最新版本。', { title: '检查更新', kind: 'success' })
    expect(currentDialog.value).toMatchObject({
      mode: 'message',
      title: '检查更新',
      message: '当前已是最新版本。',
      okLabel: '知道了',
      cancelLabel: null,
      kind: 'success',
    })
    answerDialog(true)
    await expect(pending).resolves.toBeUndefined()
    expect(currentDialog.value).toBeNull()
  })

  it('同时弹出多个时按顺序排队，一次只显示一个', async () => {
    const first = ask('第一个')
    const second = ask('第二个')
    expect(currentDialog.value?.message).toBe('第一个')
    answerDialog(true)
    expect(currentDialog.value?.message).toBe('第二个')
    answerDialog(false)
    expect(currentDialog.value).toBeNull()
    await expect(first).resolves.toBe(true)
    await expect(second).resolves.toBe(false)
  })
})
