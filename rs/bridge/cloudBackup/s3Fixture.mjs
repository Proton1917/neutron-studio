import { createServer } from 'node:http'
import { createInterface } from 'node:readline'

// Opt-in loopback fixture. The independent signer is the one configured by AWS's S3 client.
import { S3Client } from '@aws-sdk/client-s3'

const input = createInterface({ input: process.stdin })
const { value: secretAccessKey } = await input[Symbol.asyncIterator]().next()
input.close()
if (!secretAccessKey) throw new Error('Missing temporary test credential')
const client = new S3Client({
  region: 'us-west-2',
  credentials: { accessKeyId: 'sample', secretAccessKey },
  endpoint: 'http://127.0.0.1',
  forcePathStyle: true
})
const signer = await client.config.signer()
const objects = new Map()

async function authorized({ method, headers, url }) {
  const target = new URL(url, 'http://127.0.0.1')
  const stamp = headers['x-amz-date'].replace(/^(....)(..)(..)T(..)(..)(..)Z$/, '$1-$2-$3T$4:$5:$6Z')
  const signed = await signer.sign(
    {
      method,
      path: target.pathname,
      query: Object.fromEntries(target.searchParams),
      headers: { host: headers.host, 'x-amz-content-sha256': headers['x-amz-content-sha256'] }
    },
    { signingDate: new Date(stamp) }
  )
  return signed.headers.authorization === headers.authorization
}

const server = createServer(async (req, res) => {
  const finish = (code, body) => res.writeHead(code).end(body)
  if (!(await authorized(req))) return finish(403)
  const { pathname, searchParams } = new URL(req.url, 'http://127.0.0.1')
  if (!pathname.startsWith('/archive/')) return finish(404)
  const key = decodeURIComponent(pathname.slice('/archive/'.length))
  if (!key && req.method === 'GET' && searchParams.get('list-type') === '2') {
    const prefix = searchParams.get('prefix')
    if (prefix === null || searchParams.get('delimiter') !== '/') return finish(400)
    const rows = []
    for (const [name, data] of objects) {
      if (!name.startsWith(prefix) || name.slice(prefix.length).includes('/')) continue
      const escaped = name.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
      rows.push(
        `<Contents><Key>${escaped}</Key><Size>${data.length}</Size><LastModified>2026-12-20T00:00:00Z</LastModified></Contents>`
      )
    }
    return finish(
      200,
      `<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>false</IsTruncated>${rows.join('')}</ListBucketResult>`
    )
  }
  if (req.method === 'PUT') {
    if (objects.has(key) && req.headers['if-none-match'] === '*') return finish(412)
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    objects.set(key, Buffer.concat(chunks))
    return finish(200)
  }
  if (!objects.has(key)) return finish(404)
  if (req.method === 'GET') return finish(200, objects.get(key))
  if (req.method === 'DELETE') {
    objects.delete(key)
    return finish(204)
  }
  return finish(405)
})
server.listen(0, '127.0.0.1', () => process.stdout.write(`${server.address().port}\n`))
