import { ask } from '@tauri-apps/plugin-dialog'

/** 根据当前是否有扫描/迁移/恢复任务生成关闭确认文案。 */
export function closeConfirmMessage(scanning: boolean, migrating: boolean, restoring = false): string {
  if (restoring) {
    return scanning
      ? '正在扫描和恢复中，关闭窗口将中断当前操作。确定要关闭吗？'
      : '正在恢复原状中，关闭窗口将中断恢复。确定要关闭吗？'
  }
  if (scanning && migrating) return '正在扫描和迁移中，关闭窗口将中断当前操作。确定要关闭吗？'
  if (scanning) return '正在扫描中，关闭窗口将中断扫描。确定要关闭吗？'
  if (migrating) return '正在迁移中，关闭窗口将中断迁移。确定要关闭吗？'
  return '确定要关闭大禹磁盘管理器吗？'
}

/** 弹出系统确认框：确认返回 true；弹窗失败时退回浏览器 confirm，仍失败则允许关闭避免窗口卡死。 */
export async function confirmClose(scanning: boolean, migrating: boolean, restoring = false): Promise<boolean> {
  const message = closeConfirmMessage(scanning, migrating, restoring)
  const busy = scanning || migrating || restoring
  try {
    return await ask(message, {
      title: '关闭确认',
      kind: busy ? 'warning' : 'info',
      okLabel: '关闭',
      cancelLabel: '取消',
    })
  } catch {
    try {
      return typeof globalThis.confirm === 'function' ? globalThis.confirm(message) : true
    } catch {
      return true
    }
  }
}
