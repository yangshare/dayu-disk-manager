import { describe, expect, it } from 'vitest'
import { closeConfirmMessage } from './windowClose'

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
