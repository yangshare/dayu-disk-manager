import { afterEach, describe, expect, it } from 'vitest'
import { closeConfirmMessage, confirmClose } from './windowClose'
import { answerDialog, currentDialog } from './dialog'

afterEach(() => {
  while (currentDialog.value) answerDialog(false)
})

describe('closeConfirmMessage', () => {
  it('空闲时使用普通关闭文案', () => {
    expect(closeConfirmMessage(false, false)).toBe('确定要关闭大禹磁盘管理器吗？')
  })

  it('扫描、迁移及两者同时进行时分别提示对应中断风险', () => {
    expect(closeConfirmMessage(true, false)).toBe('正在扫描中，关闭窗口将中断扫描。确定要关闭吗？')
    expect(closeConfirmMessage(false, true)).toBe('正在迁移中，关闭窗口将中断迁移。确定要关闭吗？')
    expect(closeConfirmMessage(true, true)).toBe('正在扫描和迁移中，关闭窗口将中断当前操作。确定要关闭吗？')
  })

  it('恢复原状进行中提示将中断恢复', () => {
    expect(closeConfirmMessage(false, false, true)).toBe('正在恢复原状中，关闭窗口将中断恢复。确定要关闭吗？')
    expect(closeConfirmMessage(true, false, true)).toBe('正在扫描和恢复中，关闭窗口将中断当前操作。确定要关闭吗？')
  })
})

describe('confirmClose', () => {
  it('弹出应用内确认框并返回用户选择', async () => {
    const pending = confirmClose(false, false)
    expect(currentDialog.value).toMatchObject({
      title: '关闭确认',
      message: '确定要关闭大禹磁盘管理器吗？',
      okLabel: '关闭',
      cancelLabel: '取消',
      kind: 'info',
    })
    answerDialog(true)
    await expect(pending).resolves.toBe(true)
  })

  it('有任务进行中时使用警告样式', async () => {
    const pending = confirmClose(true, false)
    expect(currentDialog.value?.kind).toBe('warning')
    answerDialog(false)
    await expect(pending).resolves.toBe(false)
  })
})
