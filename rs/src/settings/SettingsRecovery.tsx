import { invoke } from '@tauri-apps/api/core'
import { useState } from 'react'

import { Button, Dialog } from '../shell'

export function SettingsRecovery({ error, onRetry }: { error: string; onRetry: () => void }) {
  const [confirm, setConfirm] = useState(false)
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState('')

  async function recover() {
    setBusy(true)
    setFailure('')
    try {
      await invoke('reset_invalid_settings')
      onRetry()
    } catch (cause) {
      setFailure(typeof cause === 'string' ? cause : '恢复失败，请重新读取。')
    } finally {
      setBusy(false)
      setConfirm(false)
    }
  }

  return (
    <div>
      <p role="alert">{failure || error}</p>
      <Button onClick={onRetry} disabled={busy}>
        重新读取
      </Button>
      {error.startsWith('RS 设置文件无效') && (
        <Button variant="ghost" onClick={() => setConfirm(true)} disabled={busy}>
          恢复默认设置…
        </Button>
      )}
      {confirm && (
        <Dialog
          title="恢复默认设置？"
          onClose={() => {
            if (!busy) setConfirm(false)
          }}
          footer={
            <>
              <Button disabled={busy} onClick={() => setConfirm(false)}>
                取消
              </Button>
              <Button variant="primary" disabled={busy} onClick={() => void recover()}>
                {busy ? '正在恢复…' : '保留原文件并恢复'}
              </Button>
            </>
          }>
          <p>将恢复内置模型和系统代理。发送消息前，请先检查模型、接口地址和代理。</p>
          <p>聊天记录和钥匙串不变。原设置保留在 RS 资料目录的 settings.invalid.json 或 settings.invalid-2.json 中。</p>
        </Dialog>
      )}
    </div>
  )
}
