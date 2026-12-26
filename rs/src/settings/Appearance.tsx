import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'

import { Button, Switch } from '../shell'

export interface ReadingOptions {
  theme: 'system' | 'light' | 'dark'
  zoom: number
  sidebarWidth: number
  fontSize: number
  wide: boolean
  serif: boolean
}

const defaults: ReadingOptions = {
  theme: 'system',
  zoom: 100,
  sidebarWidth: 275,
  fontSize: 14,
  wide: false,
  serif: false
}

export function useAppearance(report: (reason: unknown) => void) {
  const [options, setOptions] = useState(defaults)
  const changed = useRef(false)
  useEffect(() => {
    let active = true
    void invoke<ReadingOptions>('get_appearance').then((value) => {
      if (active && !changed.current) setOptions(value)
    }, report)
    return () => {
      active = false
    }
  }, [report])
  useLayoutEffect(() => {
    document.body.dataset.wide = String(options.wide)
    document.body.dataset.serif = String(options.serif)
    document.body.style.setProperty('--rs-message-font-size', options.fontSize + 'px')
  }, [options])
  const save = useCallback(
    (value: ReadingOptions) => {
      void invoke('set_appearance', { options: value }).catch(report)
    },
    [report]
  )
  useEffect(() => {
    if (!changed.current) return
    const timer = window.setTimeout(() => save(options), 100)
    return () => window.clearTimeout(timer)
  }, [options, save])
  const update = useCallback((patch: Partial<ReadingOptions>) => {
    changed.current = true
    setOptions((current) => ({ ...current, ...patch }))
  }, [])
  return { options, update }
}

export function Appearance({ options, update }: ReturnType<typeof useAppearance>) {
  return (
    <section className="rs-settings-detail">
      <div className="rs-settings-card reading-options">
        <h2>外观</h2>
        <label className="rs-setting-choice">
          主题
          <select value={options.theme} onChange={(e) => update({ theme: e.target.value as ReadingOptions['theme'] })}>
            <option value="system">跟随系统</option>
            <option value="light">浅色</option>
            <option value="dark">深色</option>
          </select>
        </label>
        <label className="rs-setting-choice">
          界面缩放
          <select value={options.zoom} onChange={(e) => update({ zoom: Number(e.target.value) })}>
            {Array.from(new Set([70, 80, 90, 100, 110, 120, 125, 130, 140, 150, options.zoom]))
              .sort((a, b) => a - b)
              .map((value) => (
                <option key={value} value={value}>
                  {value}%
                </option>
              ))}
          </select>
        </label>
        <label className="rs-setting-choice">
          侧栏宽度
          <span>
            <input
              type="range"
              min={200}
              max={360}
              step={1}
              value={options.sidebarWidth}
              onChange={(e) => update({ sidebarWidth: e.target.valueAsNumber })}
            />
            <output>{options.sidebarWidth} px</output>
          </span>
        </label>
        <div className="rs-setting-choice">
          宽屏模式
          <Switch label="宽屏模式" checked={options.wide} onChange={(wide) => update({ wide })} />
        </div>
        <div className="rs-setting-choice">
          衬线字体
          <Switch label="衬线字体" checked={options.serif} onChange={(serif) => update({ serif })} />
        </div>
        <label className="rs-setting-choice">
          消息字号
          <span>
            <input
              type="range"
              min={12}
              max={22}
              step={1}
              value={options.fontSize}
              onChange={(e) => update({ fontSize: e.target.valueAsNumber })}
            />
            <output>{options.fontSize} px</output>
          </span>
        </label>
        <p className="rs-settings-muted">外观更改会自动保存。也可以拖动侧栏边缘调整宽度。</p>
        <Button onClick={() => update(defaults)}>恢复默认外观</Button>
      </div>
    </section>
  )
}
