import { DataApiError, ErrorCode } from '@shared/data/api/errors'
import type { DataApiDataChangeEffect, DataRequest, DataResponse } from '@shared/data/api/types'
import { IpcError, IpcErrorCode, type IpcResult } from '@shared/ipc/errors/IpcError'
import { IpcChannel } from '@shared/IpcChannel'

import type { Bridge, DataHandler, RpcHandler } from './contract'

type Listener = (...args: any[]) => void

function events() {
  const listeners = new Map<string, Set<Listener>>()
  function on(name: string, callback: Listener): () => void {
    const list = listeners.get(name) ?? new Set<Listener>()
    listeners.set(name, list)
    const subscription: Listener = (...args) => callback(...args)
    list.add(subscription)
    return () => {
      list.delete(subscription)
      if (!list.size && listeners.get(name) === list) listeners.delete(name)
    }
  }
  function emit(name: string, ...args: unknown[]) {
    for (const callback of [...(listeners.get(name) ?? [])]) callback(...args)
  }
  return { on, emit }
}

export function createBridge() {
  const routes = new Map<string, RpcHandler>()
  const endpoints: [RegExp, DataHandler][] = []
  const channels = new Map<string, (...args: any[]) => unknown>()
  const rpcEvents = events()
  const dataEvents = events()
  const nativeEvents = events()
  const tasks: Array<() => void | Promise<void>> = []

  async function request(route: string, input?: unknown, meta?: unknown): Promise<IpcResult<unknown>> {
    try {
      const handler = routes.get(route)
      if (!handler) throw new IpcError(IpcErrorCode.ROUTE_NOT_FOUND, '此版本暂不支持该操作（' + route + '）')
      return { ok: true, data: await handler(input, meta) }
    } catch (error) {
      return { ok: false, error: IpcError.from(error).toJSON() }
    }
  }

  async function dataRequest(req: DataRequest): Promise<DataResponse> {
    const { id, path, method } = req
    try {
      for (const [pattern, handle] of endpoints) {
        const match = path.match(pattern)
        if (!match) continue
        const data = await handle(req, match)
        return { id, data, status: data === undefined ? 204 : method === 'POST' ? 201 : 200 }
      }
      throw new DataApiError(ErrorCode.NOT_FOUND, '此版本暂不支持该资料类型（' + path.split('/')[1] + '）', 404)
    } catch (reason) {
      const error =
        reason instanceof DataApiError
          ? reason
          : new DataApiError(
              ErrorCode.INVALID_OPERATION,
              reason instanceof Error ? reason.message : String(reason),
              400
            )
      return { id, status: error.status, error: error.toJSON() }
    }
  }

  const api: Record<string, unknown> = {
    ipcApi: { request, on: rpcEvents.on },
    dataApi: {
      request: dataRequest,
      onDataChanged: (fn: (effects: DataApiDataChangeEffect[]) => void) => dataEvents.on('changed', fn)
    }
  }

  async function invoke(name: string, ...args: unknown[]) {
    const handle = channels.get(name)
    if (!handle) throw new Error('不支持的窗口操作（' + name + '）')
    return handle(...args)
  }

  const electron = {
    process: { platform: 'darwin', env: { NODE_ENV: import.meta.env.MODE } },
    ipcRenderer: {
      on: nativeEvents.on,
      invoke,
      send: (name: string, ...args: unknown[]) => void invoke(name, ...args)
    }
  }
  Object.assign(window, { api, electron })

  const bridge: Bridge = {
    rpc(route, handle) {
      if (routes.has(route)) throw new Error('重复的操作接口 ' + route)
      routes.set(route, handle)
    },
    data(path, handle) {
      if (path.global || path.sticky) throw new Error('资料路径不能携带匹配状态')
      endpoints.push([path, handle])
    },
    expose(key, value) {
      if (Object.hasOwn(api, key)) throw new Error('重复的窗口接口 ' + key)
      api[key] = value
    },
    emit: rpcEvents.emit,
    changed: (effects) => dataEvents.emit('changed', effects),
    channel: (name, ...args) => nativeEvents.emit(name, {}, ...args),
    handle(name, callback) {
      if (channels.has(name)) throw new Error('重复的事件接口 ' + name)
      channels.set(name, callback)
    },
    ready: (task) => tasks.push(task)
  }

  // Keep the original logger's window-local output. Never forward message payloads or credentials to disk.
  bridge.handle(IpcChannel.App_LogToMain, () => undefined)
  return {
    bridge,
    start: async () => {
      await Promise.all(tasks.map((task) => task()))
    }
  }
}
