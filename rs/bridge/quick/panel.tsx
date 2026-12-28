import { X } from 'lucide-react'
import { useEffect, useState } from 'react'

import { Button } from '@cherrystudio/ui'
import QuickAssistantView from '@renderer/components/quickAssistant/home/QuickAssistantView'
import { ipcApi } from '@renderer/ipc'
import { toast } from '@renderer/services/toast'

import { quick } from './index'

import './quick.css'

const controls = {
  setPinned: (isPinned: boolean) => {
    void ipcApi.request('quick_assistant.set_pin', { isPinned })
  },
  hide: () => {
    void ipcApi.request('quick_assistant.hide')
  },
  subscribeShown: (notify: () => void) => ipcApi.on('quick_assistant.shown', notify),
  readClipboard: () => quick<string | null>('clipboard')
}

export function QuickPanel() {
  const [saving, setSaving] = useState(false)
  useEffect(() => {
    void quick('ready')
  }, [])
  return (
    <section className="rs-quick" role="dialog" aria-label="快捷助手">
      <header data-tauri-drag-region>
        <span data-tauri-drag-region>快捷助手 · 临时会话</span>
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label="结束临时会话"
          title="结束临时会话"
          disabled={saving}
          onClick={() => void ipcApi.request('quick_assistant.close')}>
          <X size={15} />
        </Button>
      </header>
      <QuickAssistantView
        windowControls={controls}
        onSaved={(id) => void quick('saved', { id }).catch(() => toast.error('话题已保存，请从话题列表打开。'))}
        onSavingChange={setSaving}
      />
    </section>
  )
}
