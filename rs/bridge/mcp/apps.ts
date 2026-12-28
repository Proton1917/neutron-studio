import { invoke } from '@tauri-apps/api/core'

import type { InputFor } from '@shared/ipc/types'
import { McpAppResultMetadataSchema } from '@shared/types/mcpApp'

import type { Bridge } from '../contract'
import { getToolInfo, toolOutput, type ToolSegment } from './approval'

type Open = InputFor<'mcp.app.open'>
type View = { doc?: string; frame?: HTMLIFrameElement; destroy?: () => void; timer?: number }

export function installApps(bridge: Bridge, allowed: (topic: string, alias: string) => Promise<boolean>) {
  const views = new Map<string, View>()
  async function close(id: string) {
    const view = views.get(id)
    if (!view) return
    views.delete(id)
    window.clearTimeout(view.timer)
    view.destroy?.()
    if (view.frame) view.frame.removeAttribute('src')
    if (view.doc) await invoke('mcp_app_close', { id: view.doc })
    else await invoke('mcp_stop', { id })
  }

  bridge.rpc('mcp.app.close', ({ id }) => close(id))
  bridge.rpc('mcp.app.open', async ({ topicId, messageId, toolCallId, requestId: id }: Open) => {
    if (views.has(id)) throw new Error('该应用已打开。')
    const view: View = {}
    views.set(id, view)
    try {
      const segment = await invoke<ToolSegment | null>('mcp_tool_result', { topicId, messageId, callId: toolCallId })
      if (!segment || segment.call.id !== toolCallId || segment.status !== 'success' || !segment.approved)
        throw new Error('找不到已批准的工具结果。')
      const output = toolOutput(segment)
      const { app, appInput } = McpAppResultMetadataSchema.parse(output.metadata)
      const alias = segment.call.name
      async function verify() {
        const info = getToolInfo(alias)
        if (
          views.get(id) !== view ||
          info?.serverId !== app.serverId ||
          info.serverKey !== app.serverKey ||
          info.resourceUri !== app.resourceUri ||
          info.name !== app.toolName ||
          !(await allowed(topicId, alias)) ||
          views.get(id) !== view
        )
          throw new Error('应用来源或工具权限已变更。')
      }
      await verify()
      if (new TextEncoder().encode(JSON.stringify(output)).length > 4 * 1024 * 1024) throw new Error('应用结果过大。')
      const html = await invoke<string>('mcp_app_resource', { serverId: app.serverId, alias, uri: app.resourceUri, id })
      await verify()
      const doc = await invoke<string>('mcp_app_publish', { html })
      if (views.get(id) !== view) {
        await invoke('mcp_app_close', { id: doc })
        throw new Error('已关闭。')
      }
      view.doc = doc
      const src = 'rsmcp://localhost/' + doc
      const fail = () => {
        if (views.get(id) !== view) return
        void close(id)
        bridge.emit('mcp.app.state_changed', { id, state: 'error' })
      }
      view.timer = window.setTimeout(fail, 15000)
      const { AppBridge, PostMessageTransport } = await import('@modelcontextprotocol/ext-apps/app-bridge')
      const host = new AppBridge(
        null,
        { name: 'Neutron Studio RS', version: '1' },
        {},
        {
          hostContext: {
            displayMode: 'inline',
            availableDisplayModes: ['inline'],
            locale: document.documentElement.lang || 'zh-CN',
            theme: document.body.classList.contains('dark') ? 'dark' : 'light'
          }
        }
      )
      view.destroy = () => {
        void host.close()
      }
      host.onsizechange = ({ height }) => {
        if (views.get(id) === view && height !== undefined && Number.isFinite(height))
          bridge.emit('mcp.app.state_changed', {
            id,
            state: 'size',
            height: Math.min(640, Math.max(80, Math.ceil(height)))
          })
      }
      host.oninitialized = () => {
        void (async () => {
          await verify()
          await host.sendToolInput({ arguments: appInput })
          await verify()
          await host.sendToolResult({ content: output.content })
          window.clearTimeout(view.timer)
          bridge.emit('mcp.app.state_changed', { id, state: 'ready' })
        })().catch(fail)
      }
      mounts.set(id, (frame) => {
        if (view.frame === frame) return
        const child = frame.contentWindow
        if (!child || frame.sandbox.value !== 'allow-scripts' || view.frame || frame.hasAttribute('srcdoc'))
          return fail()
        view.frame = frame
        void host
          .connect(new PostMessageTransport(child, child))
          .then(() => {
            if (views.get(id) === view && frame.isConnected) frame.src = src
          })
          .catch(fail)
      })
      const destroy = view.destroy
      view.destroy = () => {
        mounts.delete(id)
        destroy()
      }
      return { id, src, partition: 'rs-mcp-' + id, origins: [] }
    } catch (error) {
      await close(id)
      throw error
    }
  })
  const mounts = new Map<string, (frame: HTMLIFrameElement) => void>()
  bridge.expose('rsMcpApp', { mount: (id: string, frame: HTMLIFrameElement) => mounts.get(id)?.(frame) })
  window.addEventListener(
    'pagehide',
    () => {
      for (const id of views.keys()) void close(id)
    },
    { once: true }
  )
  return close
}
