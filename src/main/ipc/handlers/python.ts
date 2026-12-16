import { application } from '@application'
import type { pythonRequestSchemas } from '@shared/ipc/schemas/python'
import type { IpcHandlersFor } from '@shared/ipc/types'

export const pythonHandlers: IpcHandlersFor<typeof pythonRequestSchemas> = {
  'python.execute': async ({ script, context, timeout }, { senderId }) => {
    const window = senderId && application.get('WindowManager').getWindow(senderId)
    if (!window) throw new Error('Python execution requires a managed window')
    return application.get('PythonService').runScript(window.webContents, script, context, timeout)
  }
}
