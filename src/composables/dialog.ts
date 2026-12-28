import { shallowRef } from 'vue'

export type DialogKind = 'info' | 'warning' | 'error' | 'success'

export interface DialogOptions {
  title?: string
  okLabel?: string
  cancelLabel?: string
  kind?: DialogKind
}

export interface DialogRequest {
  id: number
  mode: 'ask' | 'message'
  title: string
  message: string
  okLabel: string
  /** message 模式下为 null（不显示取消按钮）。 */
  cancelLabel: string | null
  kind: DialogKind
  resolve: (confirmed: boolean) => void
}

/** 当前正在显示的对话框；同一时刻只显示一个，其余排队等待。 */
export const currentDialog = shallowRef<DialogRequest | null>(null)

const queue: DialogRequest[] = []
let nextId = 1

function enqueue(request: Omit<DialogRequest, 'id' | 'resolve'>): Promise<boolean> {
  return new Promise<boolean>((resolve) => {
    const item: DialogRequest = { ...request, id: nextId++, resolve }
    if (currentDialog.value) queue.push(item)
    else currentDialog.value = item
  })
}

/** 应用内确认框：确认返回 true，取消/关闭返回 false。 */
export function ask(message: string, options: DialogOptions = {}): Promise<boolean> {
  return enqueue({
    mode: 'ask',
    title: options.title ?? '请确认',
    message,
    okLabel: options.okLabel ?? '确定',
    cancelLabel: options.cancelLabel ?? '取消',
    kind: options.kind ?? 'info',
  })
}

/** 应用内消息框：只有一个确认按钮，关闭后返回。 */
export async function message(message: string, options: DialogOptions = {}): Promise<void> {
  await enqueue({
    mode: 'message',
    title: options.title ?? '提示',
    message,
    okLabel: options.okLabel ?? '知道了',
    cancelLabel: null,
    kind: options.kind ?? 'info',
  })
}

/** 关闭当前对话框并推进到队列中的下一个。 */
export function answerDialog(confirmed: boolean): void {
  const current = currentDialog.value
  if (!current) return
  currentDialog.value = queue.shift() ?? null
  current.resolve(confirmed)
}
