export function addressError(address: string, proxy = false) {
  try {
    const url = new URL(address)
    if (url.username || url.password || /[?#]/.test(address)) {
      return '地址不能包含账号、密码、查询参数或片段。'
    }
    if (proxy && !/^(?:https?|socks4a?|socks5h?):\/\/[^/]+\/?$/i.test(address)) {
      return '代理仅支持 HTTP、HTTPS 和 SOCKS，地址不能带路径。'
    }
    if (
      url.hostname &&
      url.port !== '0' &&
      !/[\\\s\p{Cc}]/u.test(address) &&
      /^[a-z0-9]+:\/\/[^/]/i.test(address) &&
      (proxy || ['https:', 'http:'].includes(url.protocol))
    )
      return ''
  } catch {
    // URL parser errors may contain private input.
  }
  return proxy ? '请检查代理地址。' : '请填写完整的 HTTP 或 HTTPS 接口地址。'
}
