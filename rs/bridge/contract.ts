import type { DataApiDataChangeEffect, DataRequest } from '@shared/data/api/types'

export type RpcHandler = (input: any, meta?: unknown) => unknown
export type DataHandler = (request: DataRequest, match: RegExpMatchArray) => unknown

export interface Bridge {
  rpc(route: string, handle: RpcHandler): void
  data(path: RegExp, handle: DataHandler): void
  expose(key: string, value: unknown): void
  emit(event: string, payload: unknown): void
  changed(effects: DataApiDataChangeEffect[]): void
  channel(name: string, ...args: unknown[]): void
  handle(name: string, callback: (...args: any[]) => unknown): void
  ready(task: () => Promise<void> | void): void
}
