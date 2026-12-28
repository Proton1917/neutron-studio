import { useState } from 'react'

import { Button, Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle, Input, Label } from '@cherrystudio/ui'
import { createPopup, type PopupInjectedProps } from '@renderer/services/popup'

import { packageServer, type Manifest } from './packages'

type Props = { manifest: Manifest }
type Values = Record<string, string>

function PackageReview({ manifest, open, resolve }: Props & PopupInjectedProps<Values | null>) {
  const [values, setValues] = useState<Values>(() =>
    Object.fromEntries(Object.entries(manifest.user_config).map(([key, field]) => [key, String(field.default ?? '')]))
  )
  const [error, setError] = useState('')
  const config = manifest.server.mcp_config
  const confirm = () => {
    try {
      packageServer(manifest, '扩展目录', values)
      resolve(values)
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : '请检查扩展配置。')
    }
  }
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) resolve(null)
      }}>
      <DialogContent aria-describedby={undefined} className="max-h-[80vh] overflow-auto">
        <DialogHeader>
          <DialogTitle>确认导入 MCP 扩展</DialogTitle>
        </DialogHeader>
        <div className="grid min-w-0 gap-3 text-sm">
          <strong>
            {manifest.display_name || manifest.name} · {manifest.version}
          </strong>
          {manifest.author?.name && <span>作者　{manifest.author.name}</span>}
          <p>导入后服务保持停用。启用时，扩展将以当前用户的权限运行。请先检查来源、启动命令和参数。</p>
          <div>入口文件　{manifest.server.entry_point}</div>
          <pre className="rounded-md bg-muted p-2 break-all whitespace-pre-wrap">
            {JSON.stringify([config.command, ...config.args], null, 2)}
          </pre>
          {Object.keys(config.env).length > 0 && <p>环境变量　{Object.keys(config.env).join('、')}</p>}
          {Object.entries(manifest.user_config).map(([key, field]) => (
            <Label key={key} className="grid gap-1">
              {field.title || key}
              {field.required ? '（必填）' : ''}
              {field.description && <small>{field.description}</small>}
              <Input
                type={field.sensitive ? 'password' : field.type === 'number' ? 'number' : 'text'}
                autoComplete="off"
                value={values[key]}
                onChange={(e) => setValues({ ...values, [key]: e.target.value })}
              />
            </Label>
          ))}
          {error && <p role="alert">{error}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => resolve(null)}>
            取消
          </Button>
          <Button onClick={confirm}>确认导入</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export const reviewPackage = createPopup<Props, Values | null>(PackageReview, { dismissResult: null })
