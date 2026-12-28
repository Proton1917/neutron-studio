import { invoke } from '@tauri-apps/api/core'
import * as z from 'zod'

import { CreateMcpServerSchema } from '@shared/data/api/schemas/mcpServers'

import type { Bridge } from '../contract'
import type { Catalog } from './catalog'

const connection = z.object({
  command: z.string().trim().min(1),
  args: z.array(z.string()).default([]),
  env: z.record(z.string(), z.string()).default({})
})
const manifestSchema = z.object({
  name: z.string().trim().min(1),
  display_name: z.string().trim().optional(),
  version: z.string().min(1),
  description: z.string().optional(),
  long_description: z.string().optional(),
  dxt_version: z.string().optional(),
  manifest_version: z.string().optional(),
  author: z.object({ name: z.string().optional() }).optional(),
  keywords: z.array(z.string()).optional(),
  compatibility: z.object({ platforms: z.array(z.string()).optional() }).optional(),
  server: z.object({
    type: z.string().min(1),
    entry_point: z.string().min(1),
    mcp_config: connection.extend({
      platform_overrides: z
        .object({
          darwin: z
            .object({
              command: z.string().optional(),
              args: z.array(z.string()).optional(),
              env: z.record(z.string(), z.string()).optional()
            })
            .optional()
        })
        .optional()
    })
  }),
  user_config: z
    .record(
      z.string(),
      z.object({
        type: z.string(),
        required: z.boolean().optional(),
        sensitive: z.boolean().optional(),
        title: z.string().optional(),
        description: z.string().optional(),
        default: z.union([z.string(), z.boolean(), z.number()]).optional()
      })
    )
    .default({})
})
export type Manifest = z.infer<typeof manifestSchema>
type Format = 'dxt' | 'mcpb'
type Values = Record<string, string>
type Upload = { fileName: string; buffer: ArrayBuffer }

export function parseManifest(data: unknown, format: Format) {
  const result = manifestSchema.safeParse(data)
  if (!result.success || !result.data[format === 'dxt' ? 'dxt_version' : 'manifest_version']) {
    throw new Error('扩展清单不完整，请核对文件格式和服务入口。')
  }
  const manifest = result.data
  const platforms = manifest.compatibility?.platforms
  if (platforms?.length && !platforms.includes('darwin')) throw new Error('此扩展未声明支持 macOS。')
  const config = manifest.server.mcp_config
  const override = config.platform_overrides?.darwin
  if (override) {
    config.command = override.command ?? config.command
    config.args = override.args ?? config.args
    config.env = { ...config.env, ...override.env }
  }
  for (const key of Object.keys(config.env)) {
    if (
      !/^[a-z_][a-z_0-9]*$/i.test(key) ||
      /^(?:DYLD_|LD_|NODE_OPTIONS$|NODE_PATH$|PYTHONPATH$|PYTHONHOME$|PATH$|HOME$|BASH_ENV$|ENV$)/i.test(key)
    ) {
      throw new Error('扩展中包含会改变程序加载行为的环境变量。')
    }
  }
  return manifest
}

export function packageServer(manifest: Manifest, dir: string, values: Values) {
  const config = manifest.server.mcp_config
  const substitute = (text: string, env = false) => {
    const resolved = text.replace(/\$\{([^}]+)\}/g, (_, variable: string) => {
      if (variable === '__dirname') return dir
      if (variable === '/' || variable === 'pathSeparator') return '/'
      const key = variable.replace(/^user_config\./, '')
      const field = manifest.user_config[key]
      if (!variable.startsWith('user_config.') || !Object.hasOwn(manifest.user_config, key)) {
        throw new Error('清单包含未声明或不支持的变量。')
      }
      if (field.sensitive && !env) throw new Error('敏感配置只能通过环境变量传递。')
      const value = Object.hasOwn(values, key) ? values[key] : String(field.default ?? '')
      if (field.required && !value.trim()) throw new Error('请填写必需的扩展配置。')
      return value
    })
    if (resolved.includes('\0') || /(^|[\\/])\.\.([\\/]|$)/.test(resolved)) throw new Error('无效的扩展参数或路径。')
    return resolved
  }
  const absolute = (text: string) => (text.startsWith('./') ? dir + '/' + text.slice(2) : text)
  let command = absolute(substitute(config.command))
  const entry = manifest.server.entry_point.replace(/^\.\//, '')
  if (command === entry) command = dir + '/' + entry
  if (!command.trim() || /[\r\n]/.test(command)) throw new Error('无效的启动命令。')
  const args = config.args.map((arg) => {
    const text = substitute(arg)
    return text === entry ? dir + '/' + entry : absolute(text)
  })
  const env = Object.fromEntries(Object.entries(config.env).map(([name, value]) => [name, substitute(value, true)]))
  const stamp = Date.now()
  return CreateMcpServerSchema.parse({
    name: manifest.display_name || manifest.name,
    description: manifest.description || manifest.long_description,
    command,
    args,
    env,
    type: 'stdio',
    isActive: false,
    installSource: 'manual',
    isTrusted: true,
    dxtVersion: manifest.manifest_version || manifest.dxt_version,
    dxtPath: dir,
    provider: manifest.author?.name,
    tags: manifest.keywords,
    installedAt: stamp,
    trustedAt: stamp
  })
}

export async function upload(
  catalog: Pick<Catalog, 'install'>,
  format: Format,
  input: Upload,
  review: (manifest: Manifest) => Promise<Values | null>
) {
  const { fileName, buffer } = input
  if (
    !fileName.toLowerCase().endsWith('.' + format) ||
    /[\\/\0]/.test(fileName) ||
    !(buffer instanceof ArrayBuffer) ||
    !buffer.byteLength ||
    buffer.byteLength > 100 * 1024 * 1024
  ) {
    throw new Error('请选择大小不超过 100 MiB 的对应扩展文件。')
  }
  const bytes = buffer.slice(0)
  const request = <T>(action: 'preview' | 'install') =>
    invoke<T>('mcp_package_import', bytes, {
      headers: { 'x-rs-mcp-action': action }
    })
  const manifest = parseManifest(await request('preview'), format)
  const values = await review(manifest)
  if (!values) return { success: false, cancelled: true }
  packageServer(manifest, '扩展目录', values)
  const { id, extractDir } = await request<{ id: string; extractDir: string }>('install')
  let keep = false
  try {
    const server = await catalog.install(packageServer(manifest, extractDir, values))
    keep = true
    return { success: true, data: { server } }
  } finally {
    await invoke('mcp_package_discard', { id, keep })
  }
}

export function installPackages(bridge: Bridge, catalog: Catalog) {
  for (const format of ['dxt', 'mcpb'] as const) {
    bridge.rpc('mcp.package.upload_' + format, async (input: Upload) => {
      try {
        return await upload(catalog, format, input, async (manifest) => {
          const { reviewPackage } = await import('./packageReview')
          return reviewPackage.show({ manifest })
        })
      } catch (reason) {
        return {
          success: false,
          error:
            typeof reason === 'string'
              ? reason
              : reason instanceof Error && !(reason instanceof z.ZodError)
                ? reason.message
                : '扩展配置无效。'
        }
      }
    })
  }
}
