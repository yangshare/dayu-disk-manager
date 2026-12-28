const PREFIXES = ['IO 错误', 'Win32 错误', 'store 错误', '迁移失败', 'VSS 错误', 'junction 错误', 'safety 预检失败', '任务冲突']

/** 把后端/系统错误转成不懂电脑也能看懂的文案。 */
export function humanizeError(message: unknown, operation: 'migrate' | 'restore' = 'migrate'): string {
  let text = (message instanceof Error ? message.message : String(message ?? '')).trim()
  let changed = true
  while (changed) {
    changed = false
    for (const prefix of PREFIXES) {
      if (text.startsWith(prefix)) {
        text = text.slice(prefix.length).replace(/^[\s:：]+/, '').trim()
        changed = true
      }
    }
  }
  if (!text) return '出了点问题，请再试一次'
  if (text.includes('空间不足') || text.includes('os error 112')) {
    return operation === 'restore' ? 'C 盘空间不够，没法把文件搬回来' : '目标盘空间不够了，换一个盘或清理空间后再试'
  }
  if (text.includes('占用') || text.includes('正在使用') || text.includes('拒绝访问') || text.includes('os error 5')) {
    return '文件正在被使用，请关闭相关程序后再试'
  }
  if (text.includes('用户取消')) return '已取消'
  if (text.includes('迁移记录不存在')) return '找不到这条搬移记录，请到高级模式处理'
  if (text.includes('已有迁移记录') || text.includes('不能重复迁移')) return '这个目录已经搬过了，不用再搬'
  if (text.includes('管理根目录') || text.includes('不能单独跨卷迁移')) return '这个目录要和整个程序配置一起搬，请到高级模式处理'
  if (text.includes('NTFS') || text.includes('目标卷') || text.includes('目标盘')) return '目标盘读不出来或者不合适，换一个盘再试'
  if (text.includes('已有迁移或还原任务正在运行')) return '有一个搬家任务正在进行，请等它完成后再试'
  return '出了点问题，请再试一次'
}
