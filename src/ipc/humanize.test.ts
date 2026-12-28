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
    expect(humanizeError('IO 错误: 拒绝访问 (os error 5)')).toBe('出了点问题，可以到高级模式查看详情')
    expect(humanizeError('')).toBe('出了点问题，可以到高级模式查看详情')
    expect(humanizeError(null)).toBe('出了点问题，可以到高级模式查看详情')
  })
})
