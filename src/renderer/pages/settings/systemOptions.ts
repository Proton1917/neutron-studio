export type LoginAction = 'status' | 'enable' | 'disable' | 'openSettings'
export type LoginStatus = 'enabled' | 'disabled' | 'requiresApproval' | 'unavailable' | 'isolated'

export type ExternalTool = {
  name: string
  path: string | null
  custom: boolean
  available: boolean
}

export type SystemOptions = {
  login(action: LoginAction): Promise<LoginStatus>
  inspect(names: string[]): Promise<ExternalTool[]>
  add(): Promise<ExternalTool | undefined>
  remove(name: string): Promise<void>
}

export function systemOptions(): SystemOptions | undefined {
  return (window.api as { rsSystemOptions?: SystemOptions } | undefined)?.rsSystemOptions
}
