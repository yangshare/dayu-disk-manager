# 左下角版本号 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在侧边栏左下角「本地运行 · 数据不上传」下方显示当前安装版本号（如 `v0.1.0`），取不到时不显示。

**Architecture:** `App.vue` 挂载时在 Tauri 环境调用 `getVersion()` 把版本存进本地 `ref`；模板把 `.sidebar-footer` 改为两行（原信任行 + 版本行）；`styles.css` 调整 footer 为列方向布局。不抽 composable，不改 `SettingsView.vue`（设置页保持原样）。

**Tech Stack:** Vue 3 `<script setup>` + TypeScript，Tauri 2（`@tauri-apps/api/app` 的 `getVersion`、`@tauri-apps/api/core` 的 `isTauri`），Vitest + `@vue/test-utils`（jsdom）。

**Spec:** `docs/superpowers/specs/2026-12-28-sidebar-version-design.md`

## Global Constraints

- 版本号必须来自运行时 `getVersion()`（与设置页同源、与更新插件比较的版本一致）；不得使用 `package.json` 或编译期常量。
- 不改设置页、更新弹窗、更新检查逻辑；不加后端命令、不加依赖。
- 取不到版本（非 Tauri 环境或调用 reject）时版本行整行不渲染，不能出现 `v` 空串或占位。
- 版本文案格式固定为 `v{{ version }}`（即 `v0.1.0`），颜色/字号沿用现有 footer 的 10px、`#a0a0a7`。
- 修改完成后 commit 并 push 到 `origin dev`（项目约定）。

## Review Focus

- `getVersion()` reject 时：版本行完全不存在于 DOM，页面其它部分照常渲染 —— 测试见 Task 1 步骤 1「取版本失败时不显示版本行」。
- 非 Tauri 环境（浏览器预览）：不调用 `getVersion()`、不渲染版本行 —— 测试见 Task 1 步骤 1「非 Tauri 环境不取版本也不显示」。
- 默认成功路径：版本元素文本精确为 `v0.1.0`，且信任提示仍在同一 footer 中 —— 测试见 Task 1 步骤 1「显示运行时版本号」。

---

### Task 1: 侧边栏左下角显示当前版本号

**Files:**
- Modify: `src/App.vue`（script：引入 `ref`、`getVersion`，`onMounted` 取版本；template：`.sidebar-footer`）
- Modify: `src/styles.css:85`（`.sidebar-footer` 及新增 `.sidebar-trust`）、`src/styles.css:204-207`（折叠侧栏媒体查询）
- Test: `src/App.test.ts`

**Interfaces:**
- Consumes：`getVersion(): Promise<string>`（`@tauri-apps/api/app`，已在依赖中，`SettingsView.vue:3` 同样用法）；`isTauri()`（`@tauri-apps/api/core`，`App.vue:4` 已引入）。
- Produces：`.sidebar-footer` 结构为 `div.sidebar-trust`（原 `ShieldCheck` 图标 + `span` 信任文案）+ `span.sidebar-version[data-testid="app-version"]`（文本 `v{version}`，`v-if="version"`）。

- [ ] **Step 1: 在 `src/App.test.ts` 写失败测试**

在 `mocks`（`vi.hoisted`）里新增 `getVersion: vi.fn()` 和 `isTauri: true` 两个字段，并把 core 的 mock 改为读取标志位、新增 app 模块的 mock：

```ts
const mocks = vi.hoisted(() => ({
  // ……现有字段保持不变……
  getVersion: vi.fn(),
  isTauri: true,
}))

vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => mocks.isTauri }))
vi.mock('@tauri-apps/api/app', () => ({ getVersion: mocks.getVersion }))
```

在 `beforeEach` 末尾（`advancedMode.value = false` 附近）加：

```ts
mocks.getVersion.mockReset().mockResolvedValue('0.1.0')
mocks.isTauri = true
```

在文件末尾新增测试块：

```ts
describe('App 左下角版本号', () => {
  it('显示运行时版本号', async () => {
    const wrapper = await mountApp()
    expect(mocks.getVersion).toHaveBeenCalledTimes(1)
    expect(wrapper.get('[data-testid="app-version"]').text()).toBe('v0.1.0')
    expect(wrapper.get('.sidebar-footer').text()).toContain('本地运行 · 数据不上传')
  })

  it('取版本失败时不显示版本行', async () => {
    mocks.getVersion.mockRejectedValue(new Error('boom'))
    const wrapper = await mountApp()
    expect(wrapper.find('[data-testid="app-version"]').exists()).toBe(false)
    expect(wrapper.get('.sidebar-footer').text()).not.toContain('v')
  })

  it('非 Tauri 环境不取版本也不显示', async () => {
    mocks.isTauri = false
    const wrapper = await mountApp()
    expect(mocks.getVersion).not.toHaveBeenCalled()
    expect(wrapper.find('[data-testid="app-version"]').exists()).toBe(false)
  })
})
```

- [ ] **Step 2: 运行测试确认失败**

Run: `pnpm exec vitest run src/App.test.ts`
Expected: 新增的 3 条测试 FAIL：`Unable to get text of an element that does not exist`（或找不到 `[data-testid="app-version"]`）；其它现有测试 PASS。

- [ ] **Step 3: 实现 `src/App.vue`**

- vue 引入改为 `import { onMounted, onUnmounted, ref } from 'vue'`；新增 `import { getVersion } from '@tauri-apps/api/app'`。
- 在 `const homeStore = useHomeStore()` 之后加 `const version = ref('')`。
- 在 `onMounted` 里 `appWindow` 注册的 try/catch 之后、`await scanStore.initialize()` 之前加：

```ts
if (isTauri()) {
  try { version.value = await getVersion() } catch { /* 版本号仅用于展示，失败可忽略 */ }
}
```

- 模板中把 `.sidebar-footer` 替换为：

```html
<div class="sidebar-footer">
  <div class="sidebar-trust">
    <ShieldCheck :size="15" />
    <span>本地运行 · 数据不上传</span>
  </div>
  <span v-if="version" class="sidebar-version" data-testid="app-version">v{{ version }}</span>
</div>
```

- [ ] **Step 4: 修改 `src/styles.css`**

- 第 85 行 `.sidebar-footer` 改为列方向（第一行信任提示仍是单行 flex），并新增 `.sidebar-trust`：

```css
.sidebar-footer { display: flex; flex-direction: column; align-items: flex-start; gap: 4px; padding: 12px 10px 2px; border-top: 1px solid #e5e5e8; color: #a0a0a7; font-size: 10px; }
.sidebar-trust { display: flex; align-items: center; gap: 7px; }
```

`.sidebar-version` 不再单独写规则，继承 footer 的 10px 灰色、与第一行左缘对齐。

- 第 204-207 行媒体查询（≤680px 折叠侧栏）：`.sidebar-footer span` 已有 `display: none`，会同时隐藏信任文案与版本号，保持不变；把第 206 行 `.sidebar-footer { justify-content: center; padding-left: 0; padding-right: 0; }` 改为：

```css
.sidebar-footer { align-items: center; padding-left: 0; padding-right: 0; }
```

（列方向下 `justify-content` 变成纵向对齐，改用 `align-items: center` 保持图标水平居中。）

- [ ] **Step 5: 运行测试与构建验证**

Run: `pnpm exec vitest run src/App.test.ts`
Expected: 全部 PASS（含 3 条新测试）。

Run: `pnpm test`
Expected: 全部测试文件 PASS。

Run: `pnpm build`
Expected: `vue-tsc --noEmit` 与 `vite build` 无错误完成。

- [ ] **Step 6: 提交并推送**

```bash
git add src/App.vue src/styles.css src/App.test.ts
git commit -m "feat(ui): 左下角显示当前版本号"
git push
```
