import { describe, expect, it } from 'vitest'
import { humanizeError } from './humanize'

describe('humanizeError', () => {
  it('剥离错误前缀并把空间不足转成人话', () => {
    expect(humanizeError('迁移失败: 目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'))
      .toBe('目标盘空间不够了，换一个盘或清理空间后再试')
  })

  it('被占用转成关闭程序提示', () => {
    expect(humanizeError('Win32 错误: 源目录被进程占用，请先关闭 微信：wechat'))
      .toBe('文件正在被使用，请关闭相关程序后再试')
  })

  it('迁移记录不存在', () => {
    expect(humanizeError('store 错误: 迁移记录不存在')).toBe('找不到这条搬移记录，请到高级模式处理')
  })

  it('用户取消', () => {
    expect(humanizeError('用户取消')).toBe('已取消')
  })

  it('未知错误与空值走统一兜底', () => {
    expect(humanizeError('IO 错误: 未知故障')).toBe('出了点问题，请再试一次')
    expect(humanizeError('')).toBe('出了点问题，请再试一次')
    expect(humanizeError(null)).toBe('出了点问题，请再试一次')
  })

  it('拒绝访问（os error 5）按被占用处理', () => {
    expect(humanizeError('Win32 错误: 拒绝访问。 (os error 5)')).toBe('文件正在被使用，请关闭相关程序后再试')
  })

  it('还原时空间不足提示 C 盘空间不够', () => {
    expect(humanizeError('Win32 错误: 磁盘空间不足。 (os error 112)', 'restore')).toBe('C 盘空间不够，没法把文件搬回来')
    expect(humanizeError('Win32 错误: 磁盘空间不足。 (os error 112)')).toBe('目标盘空间不够了，换一个盘或清理空间后再试')
  })

  it('已有迁移记录、管理根目录、目标卷与任务冲突各自有对应提示', () => {
    expect(humanizeError('任务冲突: 源路径已有迁移记录，不能重复迁移')).toBe('这个目录已经搬过了，不用再搬')
    expect(humanizeError('任务冲突: 源目录位于“微信文件”管理根目录内部，不能单独跨卷迁移；请迁移整个 微信文件'))
      .toBe('这个目录要和整个程序配置一起搬，请到高级模式处理')
    expect(humanizeError('safety 预检失败: 目标卷不是 NTFS（junction 需 NTFS）')).toBe('目标盘读不出来或者不合适，换一个盘再试')
    expect(humanizeError('任务冲突: 已有迁移或还原任务正在运行')).toBe('有一个搬家任务正在进行，请等它完成后再试')
  })
})
