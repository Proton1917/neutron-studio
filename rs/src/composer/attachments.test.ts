import { expect, it } from 'vitest'

import { readAttachment } from './attachments'

it('preserves UTF-8 and line breaks without corrupting binary or wrongly encoded text', async () => {
  const text = '公式 α + β\r\n下一行。\n'
  expect((await readAttachment(new File([text], '题面.md'))).attachment).toEqual({
    name: '题面.md',
    mime: 'text/plain',
    data: text
  })
  await expect(readAttachment(new File([new Uint8Array([255, 254])], 'bad.txt'))).rejects.toThrow(/UTF-8/)
  await expect(readAttachment(new File(['a\0b'], 'bad.txt'))).rejects.toThrow(/二进制/)
  await expect(readAttachment(new File(['not a png'], 'bad.png'))).rejects.toThrow(/图片/)
})
