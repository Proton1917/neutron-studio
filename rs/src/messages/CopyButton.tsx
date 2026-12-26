import { Check, Copy, CopyX } from 'lucide-react'
import { useEffect, useState } from 'react'

import { IconButton } from '../shell'

export function CopyButton({ text, label }: { text: string; label: string }) {
  const [status, setStatus] = useState<'ready' | 'copied' | 'failed'>('ready')
  useEffect(() => {
    if (status === 'ready') return
    const timeout = setTimeout(() => setStatus('ready'), 2000)
    return () => clearTimeout(timeout)
  }, [status])
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text)
      setStatus('copied')
    } catch {
      setStatus('failed')
    }
  }
  const Icon = status === 'ready' ? Copy : status === 'copied' ? Check : CopyX
  const feedback = status === 'copied' ? '已复制' : '复制失败，请手动复制'
  return (
    <IconButton size="sm" label={status === 'ready' ? label : feedback} onClick={copy}>
      <Icon size={14} />
    </IconButton>
  )
}
