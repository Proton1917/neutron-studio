import { invoke } from '@tauri-apps/api/core'

export function read<T>(scope: string, key: string): Promise<T | null> {
  return invoke('read_records', { scope, key })
}

export function list<T>(scope: string): Promise<Record<string, T>> {
  return invoke('read_records', { scope })
}

export function write(scope: string, key: string, value: unknown): Promise<void> {
  return patch(scope, { [key]: value })
}

export function remove(scope: string, key: string): Promise<void> {
  return patch(scope, {}, [key])
}

export function patch(scope: string, updates: Record<string, unknown>, deletions: string[] = []): Promise<void> {
  return invoke('patch_records', { scope, updates, deletions })
}
