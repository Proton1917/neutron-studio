export type MessageMenuBarButtonId =
  | 'assistant-continue'
  | 'user-edit'
  | 'copy'
  | 'read-aloud'
  | 'assistant-regenerate'
  | 'assistant-mention-model'
  | 'useful'
  | 'delete'
  | 'more-menu'

export const DEFAULT_MESSAGE_MENUBAR_BUTTON_IDS: MessageMenuBarButtonId[] = [
  'assistant-continue',
  'copy',
  'read-aloud',
  'user-edit',
  'assistant-regenerate',
  'assistant-mention-model',
  'useful',
  'delete',
  'more-menu'
]

export const STREAMING_DISABLED_BUTTON_IDS: ReadonlySet<MessageMenuBarButtonId> = new Set([
  'assistant-continue',
  'user-edit',
  'read-aloud',
  'delete',
  'assistant-regenerate'
])
