import { invoke } from '@tauri-apps/api/core'
import { KeyRound } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import { Button, IconButton } from '../shell'
import type { ModelConfig } from '../types'

export function ApiKey({ model, onBusy }: { model: ModelConfig; onBusy: (busy: boolean) => void }) {
  const input = useRef<HTMLInputElement>(null)
  const [present, setPresent] = useState<boolean>()
  const [attempt, setAttempt] = useState(0)
  const [busy, setBusy] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    setPresent(undefined)
    setConfirm(false)
    setMessage('')
    setError('')
    invoke<boolean>('has_api_key', { model })
      .then((found) => {
        if (active) setPresent(found)
      })
      .catch(() => {
        if (active) setError('无法查询 RS 钥匙串，请检查访问权限。')
      })
    return () => {
      active = false
    }
  }, [model, attempt])

  async function update(remove: boolean) {
    if (busy || present === undefined) return
    const key = remove ? '' : input.current?.value.trim()
    setMessage('')
    setError('')
    if (!remove && !key) {
      setError('请先输入密钥。')
      input.current?.focus()
      return
    }
    setBusy(true)
    onBusy(true)
    setConfirm(false)
    try {
      await invoke('set_api_key', { model, key })
      if (input.current) {
        input.current.value = ''
        input.current.setCustomValidity('')
      }
      setPresent(!remove)
      setMessage(remove ? '已删除密钥。' : '密钥已存入 RS 钥匙串。')
    } catch {
      setError('密钥更新失败。请检查密钥格式、当前地址和钥匙串访问权限。')
    } finally {
      setBusy(false)
      onBusy(false)
    }
  }

  return (
    <div className="rs-key" role="group" aria-label="钥匙串管理">
      <div className="rs-settings-row">
        <label htmlFor="rs-key-input">API 密钥</label>
        <span role="status" className="rs-settings-muted">
          {busy
            ? '正在更新…'
            : message || (present ? '已设置' : present === false ? '未设置' : error ? '' : '正在查询…')}
        </span>
      </div>
      <div className="rs-settings-row">
        <input
          id="rs-key-input"
          ref={input}
          type="password"
          autoComplete="new-password"
          spellCheck={false}
          autoCapitalize="none"
          autoCorrect="off"
          placeholder={present ? '输入新密钥以替换' : '添加 API 密钥'}
          disabled={busy || confirm}
          onInput={(event) => {
            const field = event.currentTarget
            field.setCustomValidity(field.value ? '请先单独保存密钥，或清空密钥输入框。' : '')
            setMessage('')
          }}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault()
              void update(false)
            }
          }}
        />
        <IconButton
          label="保存密钥"
          disabled={busy || confirm || present === undefined}
          onClick={() => void update(false)}>
          <KeyRound size={15} />
        </IconButton>
        {error && present === undefined && <Button onClick={() => setAttempt(attempt + 1)}>重新查询</Button>}
        {present && !confirm && (
          <Button variant="ghost" disabled={busy} onClick={() => setConfirm(true)}>
            删除密钥
          </Button>
        )}
      </div>
      {confirm ? (
        <div className="rs-settings-row">
          <span>删除后，共用此密钥的模型将无法认证。</span>
          <Button onClick={() => setConfirm(false)}>取消</Button>
          <Button variant="destructive" onClick={() => void update(true)}>
            确认删除
          </Button>
        </div>
      ) : (
        <p className="rs-settings-muted rs-key-hint">
          同一协议和地址的模型共用密钥。按回车保存密钥，切换模型或地址会清空输入。
        </p>
      )}
      {error && <p role="alert">{error}</p>}
    </div>
  )
}
