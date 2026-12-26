import { ArrowDown, History, MessageSquare, Moon, Search, Settings, SquarePen, Sun, Unplug } from 'lucide-react'
import {
  createContext,
  type CSSProperties,
  type ReactNode,
  type Ref,
  use,
  useEffect,
  useEffectEvent,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import { createPortal } from 'react-dom'

import neutron from '../../../build/icons/128x128.png'
import { Button, IconButton } from './controls'
import { AnchorHost } from './MessageAnchors'
import { SidebarCollapseIcon, SidebarExpandIcon } from './SidebarToggleIcons'
import { useConversationScroll } from './useConversationScroll'

import './Shell.css'

const ModelHost = createContext<HTMLElement | null | undefined>(undefined)

export function ModelSlot({ children }: { children: ReactNode }) {
  const host = use(ModelHost)
  if (host === undefined) return children
  return host ? createPortal(children, host) : null
}

export interface ShellHandle {
  showSidebar: () => void
  hideSidebar: () => void
  toggleSidebar: () => void
  scrollToBottom: () => void
  showMessage: (id: string) => void
}

interface ShellProps {
  ref?: Ref<ShellHandle>
  topicId: string | null
  title: string
  subtitle?: string
  empty: boolean
  sidebar: ReactNode
  theme?: 'system' | 'dark' | 'light'
  onTheme?: (theme: 'light' | 'dark') => void
  sidebarWidth?: number
  onSidebarWidth?: (width: number) => void
  children: ReactNode
  composer: ReactNode
  branch?: ReactNode
  inspector?: ReactNode
  onEditAssistant?: () => void
  notice?: ReactNode
  onSearch: () => void
  onNewTopic: () => void
  onSettings: () => void
  onLegacy?: () => void
  onMcp?: () => void
}

const sidebarMin = 200
const sidebarMax = 360
const sidebarDefault = 275
const clampWidth = (width: number) => Math.min(sidebarMax, Math.max(sidebarMin, Math.round(width)))

function SidebarSplitter({
  width,
  onResize,
  onCollapse
}: {
  width: number
  onResize: (width: number) => void
  onCollapse: () => void
}) {
  const [drag, setDrag] = useState<{ left: number; start: number }>()
  const resize = useEffectEvent((next: number, delta: number) => {
    if (next < sidebarMin && delta <= -200) {
      // The desktop pane reopens at 240px after a drag collapse.
      onResize(240)
      onCollapse()
      return
    }
    const value = clampWidth(next)
    if (value !== width) onResize(value)
  })

  useLayoutEffect(() => {
    if (!drag) return
    const controller = new AbortController()
    const options = { signal: controller.signal }
    const stop = () => setDrag(undefined)
    document.addEventListener(
      'mousemove',
      (event) => {
        resize(event.clientX - drag.left, event.clientX - drag.start)
      },
      options
    )
    document.addEventListener('mouseup', stop, options)
    document.addEventListener('mouseleave', stop, options)
    document.addEventListener('visibilitychange', stop, options)
    window.addEventListener('blur', stop, options)
    return () => controller.abort()
  }, [drag])

  return (
    <div
      role="separator"
      tabIndex={0}
      aria-label="调整侧栏宽度"
      aria-controls="rs-sidebar"
      aria-orientation="vertical"
      aria-valuemin={sidebarMin}
      aria-valuemax={sidebarMax}
      aria-valuenow={width}
      aria-valuetext={`${width} 像素`}
      title="拖动调整侧栏宽度，双击恢复默认宽度"
      className="rs-sidebar-splitter"
      data-resizing={!!drag}
      onMouseDown={(event) => {
        if (event.button !== 0) return
        event.preventDefault()
        setDrag({ left: event.currentTarget.parentElement!.getBoundingClientRect().left, start: event.clientX })
      }}
      onDoubleClick={() => onResize(sidebarDefault)}
      onKeyDown={(event) => {
        if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
        const next =
          event.key === 'ArrowLeft'
            ? width - 16
            : event.key === 'ArrowRight'
              ? width + 16
              : event.key === 'Home'
                ? sidebarMin
                : event.key === 'End'
                  ? sidebarMax
                  : event.key === 'Enter'
                    ? sidebarDefault
                    : null
        if (next === null) return
        event.preventDefault()
        onResize(clampWidth(next))
      }}
    />
  )
}

function useMediaQuery(query: string) {
  const [media] = useState(() => matchMedia(query))
  const [matches, setMatches] = useState(media.matches)
  useEffect(() => {
    const update = () => setMatches(media.matches)
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [media])
  return matches
}

function ThemeButton({ theme, onTheme }: Pick<ShellProps, 'theme' | 'onTheme'>) {
  const systemDark = useMediaQuery('(prefers-color-scheme: dark)')
  const dark = !theme || theme === 'system' ? systemDark : theme === 'dark'
  const Icon = dark ? Sun : Moon
  useLayoutEffect(() => {
    document.body.setAttribute('os', 'mac')
    document.body.classList.toggle('dark', dark)
    document.documentElement.classList.toggle('dark', dark)
  }, [dark])
  function toggle() {
    const next = dark ? 'light' : 'dark'
    onTheme?.(next)
  }
  return (
    <IconButton label={dark ? '切换到浅色模式' : '切换到深色模式'} onClick={toggle}>
      <Icon size={16} strokeWidth={1.8} />
    </IconButton>
  )
}

export function Shell({
  ref,
  topicId,
  title,
  subtitle,
  sidebar,
  theme,
  onTheme,
  sidebarWidth = sidebarDefault,
  onSidebarWidth,
  composer,
  children,
  notice,
  empty,
  onSearch,
  onNewTopic,
  onSettings,
  onLegacy,
  onMcp,
  onEditAssistant,
  branch,
  inspector
}: ShellProps) {
  const [modelHost, setModelHost] = useState<HTMLDivElement | null>(null)
  const narrow = useMediaQuery('(max-width: 799px)')
  const [docked, setDocked] = useState(() => localStorage.getItem('rs.sidebar') !== 'hidden')
  const [drawer, setDrawer] = useState(false)
  const sidebarVisible = narrow ? drawer : docked
  const width = clampWidth(sidebarWidth)
  const toggle = useRef<HTMLButtonElement>(null)
  const navigation = useRef<HTMLElement>(null)
  const returnToToggle = useRef(false)
  const { viewport, content, onScroll, showJump, scrollToBottom, showMessage } = useConversationScroll(topicId)
  const [host, setHost] = useState<HTMLDivElement | null>(null)
  const anchors = useMemo(() => ({ host, viewport, showMessage }), [host, viewport, showMessage])

  useLayoutEffect(() => {
    // Hidden WebKit pages suspend transitions at their initial color and position.
    const update = () => document.body.toggleAttribute('data-webview-hidden', document.hidden)
    update()
    document.addEventListener('visibilitychange', update)
    return () => {
      document.removeEventListener('visibilitychange', update)
      document.body.removeAttribute('data-webview-hidden')
    }
  }, [])

  function setSidebar(open: boolean) {
    if (narrow) {
      if (open) setDrawer(true)
      else closeDrawer()
    } else {
      if (!open && navigation.current?.contains(document.activeElement)) toggle.current?.focus()
      setDocked(open)
      localStorage.setItem('rs.sidebar', open ? 'visible' : 'hidden')
    }
  }

  useImperativeHandle(ref, () => ({
    showSidebar: () => setSidebar(true),
    hideSidebar: () => setSidebar(false),
    toggleSidebar: () => setSidebar(!sidebarVisible),
    scrollToBottom,
    showMessage(id) {
      setDrawer(false)
      showMessage(id)
    }
  }))

  useLayoutEffect(() => setDrawer(false), [topicId, narrow])
  useLayoutEffect(() => {
    if (!drawer) {
      // The toggle is in the inert chat header until React commits the close.
      if (returnToToggle.current) toggle.current?.focus()
      returnToToggle.current = false
      return
    }
    const pane = navigation.current!
    const current = pane.querySelector<HTMLButtonElement>('[aria-current="page"]')
    const target = current ?? pane.querySelector<HTMLInputElement>('input[type="search"]')
    target?.focus()
    if (!document.hidden && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
      pane.animate([{ translate: '-16px' }, { translate: '0' }], { duration: 180, easing: 'ease-out' })
    }
  }, [drawer])

  function closeDrawer() {
    returnToToggle.current = drawer
    setDrawer(false)
  }

  useEffect(() => {
    if (!drawer) return
    function onEscape(event: KeyboardEvent) {
      if (
        event.key === 'Escape' &&
        !event.isComposing &&
        !event.defaultPrevented &&
        !document.querySelector('dialog[open]')
      ) {
        closeDrawer()
      }
    }
    window.addEventListener('keydown', onEscape)
    return () => window.removeEventListener('keydown', onEscape)
  }, [drawer])

  const ToggleIcon = sidebarVisible ? SidebarCollapseIcon : SidebarExpandIcon

  return (
    <div
      className="rs-shell"
      data-drawer={narrow && drawer}
      data-sidebar={sidebarVisible}
      style={{ '--rs-sidebar-width': `${width}px` } as CSSProperties}>
      <header className="rs-titlebar" data-ui="app.title-bar" data-tauri-drag-region="">
        <div className="mac-glass-toolbar">
          <IconButton label="搜索消息" title="搜索消息  ⌘K" onClick={onSearch}>
            <Search size={16} strokeWidth={1.8} />
          </IconButton>
          <IconButton label="设置" title="设置  ⌘," onClick={onSettings}>
            <Settings size={16} strokeWidth={1.8} />
          </IconButton>
        </div>
      </header>

      <div className="rs-body">
        <nav
          className="rs-rail mac-glass-selection"
          data-glass-selection="vertical"
          aria-label="应用"
          inert={narrow && drawer}>
          <span data-glass-indicator="" data-glass-visible="" aria-hidden />
          <IconButton
            label="对话"
            data-glass-choice="chat"
            aria-current="page"
            onClick={() => (sidebarVisible ? viewport.current?.focus() : setSidebar(true))}>
            <MessageSquare size={15} fill="currentColor" />
          </IconButton>
          {onLegacy && (
            <IconButton label="旧版资料" title="只读查看旧版资料" onClick={onLegacy}>
              <History size={16} />
            </IconButton>
          )}
          {onMcp && (
            <IconButton label="MCP" onClick={onMcp}>
              <Unplug size={16} />
            </IconButton>
          )}
          <ThemeButton theme={theme} onTheme={onTheme} />
        </nav>
        {narrow && drawer && <div className="rs-scrim" onClick={closeDrawer} />}
        <aside
          ref={navigation}
          id="rs-sidebar"
          data-ui="part:conversation-navigation"
          aria-label="助手与话题"
          hidden={!sidebarVisible}
          onClick={(event) => {
            if (drawer && (event.target as Element).closest('[data-topic-id]')) closeDrawer()
          }}>
          {sidebar}
          {!narrow && docked && onSidebarWidth && (
            <SidebarSplitter width={width} onResize={onSidebarWidth} onCollapse={() => setSidebar(false)} />
          )}
        </aside>

        <main className="rs-chat" aria-label={title} inert={narrow && drawer}>
          <header className="rs-chat-header" data-tauri-drag-region="">
            <IconButton
              ref={toggle}
              label={sidebarVisible ? '隐藏侧栏' : '显示侧栏'}
              title={`${sidebarVisible ? '隐藏' : '显示'}侧栏  ⌘B`}
              aria-expanded={sidebarVisible}
              aria-controls="rs-sidebar"
              onClick={() => setSidebar(!sidebarVisible)}>
              <ToggleIcon width={19} height={19} />
            </IconButton>
            {subtitle &&
              (onEditAssistant ? (
                <Button
                  className="rs-assistant-name"
                  variant="ghost"
                  title={subtitle}
                  aria-label={`编辑助手: ${subtitle}`}
                  onClick={onEditAssistant}>
                  <span>{subtitle}</span>
                </Button>
              ) : (
                <span className="rs-assistant-name" title={subtitle}>
                  {subtitle}
                </span>
              ))}
            <div id="rs-model-slot" ref={setModelHost} />
            {branch}
          </header>
          {notice && <div className="rs-notice">{notice}</div>}
          <div className="rs-stream" ref={setHost}>
            <div
              ref={viewport}
              className="rs-viewport"
              data-follow={!showJump}
              tabIndex={0}
              aria-label="对话消息"
              role="region"
              onScroll={onScroll}>
              <div ref={content} className="rs-column rs-conversation">
                {empty && !topicId ? (
                  <div className="rs-welcome">
                    <img src={neutron} alt="" width="80" height="80" draggable={false} />
                    <h2>Neutron Studio RS</h2>
                    <Button onClick={onNewTopic}>
                      <SquarePen size={15} />
                      新建话题
                    </Button>
                  </div>
                ) : (
                  <AnchorHost value={anchors}>{children}</AnchorHost>
                )}
              </div>
            </div>
            {showJump && (
              <IconButton variant="secondary" className="rs-jump" label="回到最新消息" onClick={scrollToBottom}>
                <ArrowDown size={17} />
              </IconButton>
            )}
          </div>
          {composer && (
            <div className="rs-column rs-composer-slot">
              <ModelHost value={modelHost}>{composer}</ModelHost>
            </div>
          )}
        </main>
        {inspector}
      </div>
    </div>
  )
}
