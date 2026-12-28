const PREFIXES = ['IO 错误', 'Win32 错误', 'store 错误', '迁移失败', 'VSS 错误', 'junction 错误', 'safety 预检失败', '任务冲突']

/** 把后端/系统错误转成不懂电脑也能看懂的文案。 */
export function humanizeError(message: unknown): string {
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
  if (!text) return '出了点问题，可以到高级模式查看详情'
  if (text.includes('空间不足')) return '目标盘空间不够了，换一个盘或清理空间后再试'
  if (text.includes('占用') || text.includes('正在使用')) return '文件正在被使用，请关闭相关程序后再试'
  if (text.includes('用户取消')) return '已取消'
  if (text.includes('迁移记录不存在')) return '找不到这条搬移记录，请到高级模式处理'
  return '出了点问题，可以到高级模式查看详情'
}
