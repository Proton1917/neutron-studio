import { McpServer } from '@modelcontextprotocol/server'
import * as z from 'zod'

import { application } from '@application'
import { loggerService } from '@logger'
import { PYTHON_DEFAULT_TIMEOUT_MS, pythonTimeoutMs } from '@shared/python'

const logger = loggerService.withContext('McpServer:Python')

const PythonExecuteArgsSchema = z.object({
  code: z.string().min(1, 'Code parameter is required and must be a string').describe('The Python code to execute'),
  context: z
    .record(z.string(), z.any())
    .optional()
    .default({})
    .describe('Optional context variables to pass to the Python execution environment'),
  timeout: z
    .number()
    .positive()
    .optional()
    .default(PYTHON_DEFAULT_TIMEOUT_MS)
    .describe('Total timeout in milliseconds, including queue and startup (1000–600000, default 60000)')
})

/** Python MCP server that executes code with Pyodide. */
export function createPythonServer(): McpServer {
  const server = new McpServer({ name: 'neutron-python', version: '2.0.0' })

  server.registerTool(
    'python_execute',
    {
      description:
        'Run Python 3.14 in the Neutron Studio Pyodide sandbox. The interpreter and core standard library are local. Additional Pyodide packages load on import and require network access.',
      inputSchema: PythonExecuteArgsSchema
    },
    async ({ code, context, timeout }, ctx) => {
      logger.debug('Executing Python code via Pyodide')

      try {
        const result = await application
          .get('PythonService')
          .executeScript(code, context, pythonTimeoutMs(timeout), ctx.mcpReq.signal)
        return { content: [{ type: 'text', text: result }] }
      } catch (error) {
        logger.error('Python execution error', error as Error)
        throw error
      }
    }
  )
  return server
}
