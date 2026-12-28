// @vitest-environment jsdom
import { describe, expect, it } from 'vitest'
import { router } from './index'

describe('router', () => {
  it('根路径重定向到一键腾空间首页', async () => {
    await router.push('/')
    await router.isReady()
    expect(router.currentRoute.value.name).toBe('home')
    expect(router.currentRoute.value.path).toBe('/home')
  })
})
