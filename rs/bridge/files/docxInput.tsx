import i18n from 'i18next'
import { useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Label,
  RadioGroup,
  RadioGroupItem
} from '@cherrystudio/ui'
import { createPopup, type PopupInjectedProps } from '@renderer/services/popup'

import { DOCX_MIME, MAX_BYTES, supportsPdf } from '../../src/composer/attachments'
import type { Attachment, ModelConfig } from '../../src/types'

type Format = 'text' | NonNullable<Attachment['layout']>['format']
type Props = { documents: Attachment[]; formats: Format[]; models: string[] }
const labels = { text: 'docxText', pdf: 'docxPdf', images: 'docxImages' } as const

function decodedBytes(data: string) {
  return (data.length / 4) * 3 - (data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0)
}

function DocxInputDialog({
  documents,
  formats,
  models,
  open,
  resolve
}: Props & PopupInjectedProps<Attachment[] | null>) {
  const { t } = useTranslation('rsLegacy')
  const id = useId()
  const [choices, setChoices] = useState<Format[]>(() =>
    documents.map(({ layout }) => (layout && formats.includes(layout.format) ? layout.format : 'text'))
  )
  const [progress, setProgress] = useState('')
  const [error, setError] = useState('')
  const active = useRef<AbortController | null>(null)
  useEffect(() => () => active.current?.abort(), [])

  function cancel() {
    active.current?.abort()
    resolve(null)
  }

  async function send() {
    if (!open || active.current) return
    const controller = new AbortController()
    active.current = controller
    const { signal } = controller
    setError('')
    try {
      const result: Attachment[] = []
      let total = 0
      for (const [index, file] of documents.entries()) {
        const format = choices[index]
        if (format === 'text') {
          result.push({ name: file.name, mime: file.mime, data: file.data })
          continue
        }
        let layout = file.layout
        if (layout?.format !== format) {
          setProgress(t('docxBusy', { name: file.name }))
          const { renderDocxLayout } = await import('./docxLayout')
          signal.throwIfAborted()
          layout = { format, ...(await renderDocxLayout(file.data, format, signal)) }
          signal.throwIfAborted()
        }
        for (const page of layout.content) total += decodedBytes(page)
        if (total > MAX_BYTES) throw new Error(t('docxLimit'))
        result.push({ ...file, layout })
      }
      resolve(result)
    } catch (reason) {
      if (!signal.aborted) {
        setError(reason instanceof Error ? reason.message : t('docxError'))
        setProgress('')
        active.current = null
      }
    }
  }

  return (
    <Dialog open={open} onOpenChange={(next) => !next && cancel()}>
      <DialogContent className="max-h-[80vh] overflow-auto">
        <DialogHeader>
          <DialogTitle>{t('docxTitle')}</DialogTitle>
          <DialogDescription>{t('docxRecipients', { models: models.join(' / ') })}</DialogDescription>
        </DialogHeader>
        {documents.map((file, index) => (
          <div key={index} className="grid min-w-0 gap-2">
            <strong className="text-sm break-all" id={`${id}-file-${index}`}>
              {documents.length > 1 && `${index + 1}. `}
              {file.name}
            </strong>
            <RadioGroup
              aria-labelledby={`${id}-file-${index}`}
              value={choices[index]}
              disabled={!!progress}
              className="flex flex-wrap gap-3"
              onValueChange={(value) => {
                setError('')
                setChoices((current) => current.map((format, i) => (i === index ? (value as Format) : format)))
              }}>
              {formats.map((format) => {
                const key = `${id}-${index}-${format}`
                return (
                  <div className="flex items-center gap-2" key={format}>
                    <RadioGroupItem id={key} value={format} />
                    <Label htmlFor={key}>{t(labels[format])}</Label>
                  </div>
                )
              })}
            </RadioGroup>
            {file.layout && !formats.includes(file.layout.format) && (
              <p role="status" className="text-sm">
                {t('docxChanged')}
              </p>
            )}
          </div>
        ))}
        <div className="grid gap-1 text-sm text-muted-foreground">
          <p>{t('docxTextNote')}</p>
          {formats.length > 1 && <p>{t('docxLayoutNote')}</p>}
          {formats.includes('images') && <p>{t('docxImageCost')}</p>}
          {progress && <p role="status">{progress}</p>}
          {error && (
            <p role="alert" className="text-error">
              {error}
            </p>
          )}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={cancel}>
            {t('cancel')}
          </Button>
          <Button loading={!!progress} onClick={send}>
            {t('docxSend')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export async function chooseDocxInput(files: Attachment[], models: readonly ModelConfig[]): Promise<Attachment[]> {
  const documents = files.filter((file) => file.mime === DOCX_MIME)
  const formats: Format[] = ['text']
  if (models.every(supportsPdf)) formats.push('pdf')
  if (models.every((model) => model.vision)) formats.push('images')
  if (formats.length === 1 && !documents.some((file) => file.layout)) return files

  // A shared popup handle would return the first conversation's attachments to another simultaneous send.
  const popup = createPopup<Props, Attachment[] | null>(DocxInputDialog, { dismissResult: null })
  const chosen = await popup.show({ documents, formats, models: models.map((model) => model.name) })
  if (!chosen) throw new Error(i18n.t('docxCancelled', { ns: 'rsLegacy' }))
  let index = 0
  return files.map((file) => (file.mime === DOCX_MIME ? chosen[index++] : file))
}
