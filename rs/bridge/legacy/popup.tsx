import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@cherrystudio/ui'
import { createPopup, type PopupInjectedProps } from '@renderer/services/popup'

import { Legacy } from '../../src/legacy/Legacy'

type LegacyProps = { returnTo: Element | null }

function LegacyDialog({ open, resolve, returnTo }: PopupInjectedProps<void> & LegacyProps) {
  return (
    <Dialog open={open} onOpenChange={(next) => !next && resolve()}>
      <DialogContent
        closeLabel="关闭旧版资料"
        aria-describedby={undefined}
        className="rs-legacy-dialog"
        motion="fade-scale"
        onCloseAutoFocus={(event) => {
          if (returnTo instanceof HTMLElement && returnTo.isConnected) {
            event.preventDefault()
            returnTo.focus({ preventScroll: true })
          }
        }}>
        <DialogHeader>
          <DialogTitle>旧版资料（只读）</DialogTitle>
        </DialogHeader>
        <Legacy />
      </DialogContent>
    </Dialog>
  )
}

export const legacyPopup = createPopup<LegacyProps, void>(LegacyDialog)
