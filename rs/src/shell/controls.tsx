import { X } from 'lucide-react'
import { type ComponentProps, type ReactNode, useId, useLayoutEffect, useRef } from 'react'
import { createPortal } from 'react-dom'

import './base.css'

// Keep the 2.3.5 data slots for the shared macOS materials, using WebKit's modal focus scope.
type ButtonProps = ComponentProps<'button'> & {
  size?: 'sm' | 'md'
  variant?: 'primary' | 'secondary' | 'ghost' | 'destructive'
}

export function Button({ variant = 'secondary', size = 'md', className = '', ...props }: ButtonProps) {
  return (
    <button
      type="button"
      data-slot="button"
      data-variant={variant}
      data-size={size}
      className={`rs-button ${className}`}
      {...props}
    />
  )
}

export function IconButton({ label, className = '', ...props }: ButtonProps & { label: string }) {
  return <Button variant="ghost" aria-label={label} title={label} className={`rs-icon ${className}`} {...props} />
}

interface DialogProps {
  title: string
  children: ReactNode
  onClose: () => void
  footer?: ReactNode
  width?: number
}

export function Dialog({ title, onClose, children, footer, width = 460 }: DialogProps) {
  const ref = useRef<HTMLDialogElement>(null)
  const label = useId()

  useLayoutEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    dialog
      .querySelector<HTMLElement>(
        '.rs-dialog-body :is(input:not([type]), input[type="text"], input[type="search"], textarea):enabled'
      )
      ?.focus({ preventScroll: true })
    return () => dialog.close()
  }, [])

  return createPortal(
    <dialog
      ref={ref}
      className="rs-dialog"
      data-slot="dialog-content"
      aria-labelledby={label}
      style={{ width }}
      onCancel={(event) => {
        event.preventDefault()
        onClose()
      }}>
      <header data-tauri-drag-region="">
        <h2 id={label} data-tauri-drag-region="">
          {title}
        </h2>
        <IconButton label="关闭" onClick={onClose}>
          <X size={16} />
        </IconButton>
      </header>
      <div className="rs-dialog-body">{children}</div>
      {footer != null && <footer>{footer}</footer>}
    </dialog>,
    document.body
  )
}

interface SwitchProps {
  label: string
  checked: boolean
  onChange: (checked: boolean) => void
  disabled?: boolean
}

export function Switch({ label, checked, onChange, disabled }: SwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-checked={checked}
      data-slot="switch"
      data-state={checked ? 'checked' : 'unchecked'}
      disabled={disabled}
      onClick={() => onChange(!checked)}>
      <span data-slot="switch-thumb" />
    </button>
  )
}

interface SegmentedControlProps<T extends string> {
  label: string
  value: T
  options: readonly { label: ReactNode; value: T }[]
  onChange: (value: T) => void
}

// Native radios retain arrow-key selection. A CSS grid lets the glass lens follow hidden and resized panes.
export function SegmentedControl<T extends string>({ label, value, options, onChange }: SegmentedControlProps<T>) {
  const name = useId()
  const selected = options.findIndex((option) => option.value === value)

  return (
    <div
      style={{ gridTemplateColumns: `repeat(${options.length}, 1fr)` }}
      role="radiogroup"
      aria-label={label}
      data-slot="segmented-control"
      data-glass-selection="horizontal"
      className="mac-glass-selection rs-segments">
      {selected !== -1 && (
        <span
          aria-hidden
          data-glass-indicator=""
          data-glass-visible=""
          style={{ width: `${100 / options.length}%`, transform: `translateX(${selected * 100}%)` }}
        />
      )}
      {options.map((option) => (
        <label
          key={option.value}
          data-glass-choice={option.value}
          data-state={value === option.value ? 'active' : undefined}>
          <input type="radio" name={name} checked={value === option.value} onChange={() => onChange(option.value)} />
          {option.label}
        </label>
      ))}
    </div>
  )
}
