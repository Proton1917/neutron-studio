// The previewer's MathML conversion omits elements such as simultaneous scripts and accents.
// Build math from the source OMML in place so those elements survive at their original location.
const MATH = 'http://www.w3.org/1998/Math/MathML'
const unsupported = 'Word 包含无法完整转换的公式，请检查原件。'

function math(tag: string, ...children: (Element | string)[]) {
  const result = document.createElementNS(MATH, tag)
  result.append(...children)
  return result
}

function child(node: Element, name: string) {
  return Array.from(node.children).find((el) => el.localName === name)
}

function expression(node: Element): Element {
  const name = node.localName
  const parts = Array.from(node.children).filter((el) => !el.localName.endsWith('Pr'))
  const children = () => parts.map(expression)
  const part = (id: string) => {
    const el = child(node, id)
    return el ? expression(el) : math('mrow')
  }
  const prop = (id: string) => {
    const props = child(node, name + 'Pr')
    const pair = props && child(props, id)
    return pair && Array.from(pair.attributes).find((attr) => attr.localName === 'val')?.value
  }
  switch (name) {
    case 'oMath':
      return math('math', ...children())
    case 'r': {
      const value = parts
        .filter((el) => el.localName === 't')
        .map((el) => el.textContent)
        .join('')
      const token = /^\p{L}$/u.test(value)
        ? 'mi'
        : /^[\d.]+$/.test(value)
          ? 'mn'
          : /^[+−=÷×±()\-<>]$/.test(value)
            ? 'mo'
            : 'mtext'
      return math(token, value)
    }
    case 'f': {
      const fraction = math('mfrac', part('num'), part('den'))
      if (prop('type') === 'noBar') fraction.setAttribute('linethickness', '0')
      return fraction
    }
    case 'rad':
      return child(node, 'deg')?.textContent?.trim() && prop('degHide') !== '1'
        ? math('mroot', part('e'), part('deg'))
        : math('msqrt', part('e'))
    case 'sSup':
      return math('msup', part('e'), part('sup'))
    case 'sSub':
      return math('msub', part('e'), part('sub'))
    case 'sSubSup':
      return math('msubsup', part('e'), part('sub'), part('sup'))
    case 'sPre':
      return math('mmultiscripts', part('e'), math('mprescripts'), part('sub'), part('sup'))
    case 'limLow':
      return math('munder', part('e'), part('lim'))
    case 'limUpp':
      return math('mover', part('e'), part('lim'))
    case 'acc':
    case 'bar':
    case 'groupChr': {
      const lower = prop('pos') === 'bot' || (!prop('pos') && name === 'groupChr')
      const mark = prop('chr') ?? (name === 'acc' ? '^' : name === 'bar' ? '¯' : '⏟')
      const accent = math(lower ? 'munder' : 'mover', part('e'), math('mo', mark))
      accent.setAttribute(lower ? 'accentunder' : 'accent', 'true')
      return accent
    }
    case 'nary': {
      const sign = math('mo', prop('chr') ?? '∫')
      const limits = math(prop('limLoc') === 'undOvr' ? 'munderover' : 'msubsup', sign, part('sub'), part('sup'))
      return math('mrow', limits, part('e'))
    }
    case 'd': {
      const args = children().flatMap((e, i) => (i ? [math('mo', prop('sepChr') ?? '|'), e] : [e]))
      return math('mrow', math('mo', prop('begChr') ?? '('), ...args, math('mo', prop('endChr') ?? ')'))
    }
    case 'm':
      return math('mtable', ...children())
    case 'mr':
      return math('mtr', ...children().map((el) => math('mtd', el)))
    case 'eqArr':
      return math('mtable', ...children().map((el) => math('mtr', math('mtd', el))))
    case 'e':
    case 'num':
    case 'den':
    case 'sub':
    case 'sup':
    case 'lim':
    case 'deg':
    case 'func':
    case 'fName':
    case 'box':
      return math('mrow', ...children())
    default:
      throw new Error(unsupported)
  }
}

export function restoreMath(source: XMLDocument, body: HTMLElement) {
  const formulas = Array.from(source.getElementsByTagNameNS('*', 'oMath')).filter((el) => !el.closest('del'))
  const targets = body.querySelectorAll('article math')
  if (targets.length !== formulas.length) throw new Error(unsupported)
  targets.forEach((target, index) => {
    const converted = expression(formulas[index])
    if (formulas[index].parentElement?.localName === 'oMathPara') converted.setAttribute('display', 'block')
    target.replaceWith(converted)
  })
}
