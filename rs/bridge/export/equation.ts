import {
  BuilderElement,
  Math as Equation,
  MathFraction,
  MathLimitLower,
  MathLimitUpper,
  MathRadical,
  MathRun,
  MathSubScript,
  MathSubSuperScript,
  MathSuperScript,
  TextRun,
  type MathComponent
} from 'docx'
import katex from 'katex'

// KaTeX parses the same input as chat. Keep formula structure in Office Math, including nested matrices.
function components(element: Element): MathComponent[] {
  const children = Array.from(element.children)
  const first = () => components(children[0])
  const second = () => components(children[1])
  switch (element.localName) {
    case 'mrow':
    case 'mstyle':
    case 'mtd':
    case 'mpadded':
      return children.flatMap(components)
    case 'mn':
    case 'mi':
    case 'mo':
    case 'mtext':
      return [new MathRun(element.textContent ?? '')]
    case 'mspace':
      return [new MathRun('\u2009')]
    case 'mfrac':
      return [new MathFraction({ numerator: first(), denominator: second() })]
    case 'msqrt':
      return [new MathRadical({ children: children.flatMap(components) })]
    case 'mroot':
      return [new MathRadical({ children: first(), degree: second() })]
    case 'msup':
      return [new MathSuperScript({ children: first(), superScript: second() })]
    case 'msub':
      return [new MathSubScript({ children: first(), subScript: second() })]
    case 'msubsup':
      return [new MathSubSuperScript({ children: first(), subScript: second(), superScript: components(children[2]) })]
    case 'munder':
      return [new MathLimitLower({ children: first(), limit: second() })]
    case 'mover':
      if (element.getAttribute('accent') === 'true') {
        const glyph = new BuilderElement({
          name: 'm:chr',
          attributes: { character: { key: 'm:val', value: children[1].textContent ?? '' } }
        })
        return [
          new BuilderElement({
            name: 'm:acc',
            children: [
              new BuilderElement({ name: 'm:accPr', children: [glyph] }),
              new BuilderElement({ name: 'm:e', children: first() })
            ]
          })
        ]
      }
      return [new MathLimitUpper({ children: first(), limit: second() })]
    case 'munderover':
      return [
        new MathLimitUpper({
          children: [new MathLimitLower({ children: first(), limit: second() })],
          limit: components(children[2])
        })
      ]
    case 'mtable':
      return [
        new BuilderElement({
          name: 'm:m',
          children: children.map(
            (row) =>
              new BuilderElement({
                name: 'm:mr',
                children: Array.from(
                  row.children,
                  (cell) => new BuilderElement({ name: 'm:e', children: components(cell) })
                )
              })
          )
        })
      ]
    default:
      throw new Error('公式包含不支持的 MathML 节点')
  }
}

export function equation(tex: string, original: string, display: boolean) {
  try {
    const markup = katex.renderToString(tex, {
      output: 'mathml',
      displayMode: display,
      trust: false,
      strict: 'ignore',
      maxSize: 100
    })
    const root = new DOMParser()
      .parseFromString(markup, 'application/xml')
      .querySelector('semantics')?.firstElementChild
    if (root) return new Equation({ children: components(root) })
  } catch {
    // Preserve the user's source for incomplete expressions and unsupported constructs.
  }
  return new TextRun(original)
}
