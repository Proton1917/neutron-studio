import hljs from 'highlight.js/lib/common'
import katex from 'katex'

import 'katex/dist/katex.min.css'
import { ChevronsDownUp, ChevronsUpDown, FileCode2 } from 'lucide-react'
import { createContext, memo, use, useId, useMemo, useRef, useState } from 'react'
import ReactMarkdown, { type Components } from 'react-markdown'

import { PythonRunner } from '../python/Python'
import { IconButton } from '../shell'
import { CopyButton } from './CopyButton'
import { createMarkdownBlocks, markdownPlugins } from './markdownBlocks'

import './markdown.css'

const Runnable = createContext(false)

const Formula = memo(function Formula({ tex, raw, display = false }: { tex: string; raw: string; display?: boolean }) {
  try {
    const html = katex.renderToString(tex, {
      displayMode: display,
      trust: false,
      strict: 'ignore',
      maxSize: 100,
      output: 'htmlAndMathml'
    })
    return <span className={display ? 'md-display' : 'md-inline'} dangerouslySetInnerHTML={{ __html: html }} />
  } catch {
    // Incomplete or unsupported LaTeX remains readable while the answer streams.
    return <code className={display ? 'md-tex md-display' : 'md-tex'}>{raw}</code>
  }
})

export const CodeBlock = memo(function CodeBlock({ code, language }: { code: string; language: string }) {
  const [view, setView] = useState<'expanded' | 'preview' | 'hidden'>('expanded')
  const pre = useRef<HTMLPreElement>(null)
  const collapsed = view !== 'expanded'
  const toggle = () => {
    const long = (pre.current?.scrollHeight ?? 0) > 350
    setView(collapsed ? 'expanded' : long ? 'preview' : 'hidden')
  }
  const id = useId()
  const runnable = use(Runnable)
  const highlighted = useMemo(() => {
    if (!hljs.getLanguage(language)) return null
    return hljs.highlight(code, { language, ignoreIllegals: true }).value
  }, [code, language])
  const Chevron = collapsed ? ChevronsUpDown : ChevronsDownUp
  return (
    <div className="md-code" data-ui="part:code-block" data-view={view}>
      <div className="md-code-heading">
        <FileCode2 size={13} />
        {language || '文本'}
      </div>
      <div className="md-code-tools">
        <IconButton
          size="sm"
          label={collapsed ? '展开代码' : '折叠代码'}
          aria-controls={id}
          aria-expanded={!collapsed}
          onClick={toggle}>
          <Chevron size={14} />
        </IconButton>
        <CopyButton text={code} label="复制代码" />
      </div>
      <pre
        ref={pre}
        id={id}
        hidden={view === 'hidden'}
        tabIndex={0}
        style={{ maxHeight: view === 'preview' ? 350 : undefined }}>
        {highlighted ? <code dangerouslySetInnerHTML={{ __html: highlighted }} /> : <code>{code}</code>}
      </pre>
      {runnable && /^(py|python3?)$/i.test(language) && <PythonRunner code={code} />}
    </div>
  )
})

const components: Components = {
  pre({ node, children }) {
    const child = node?.children[0]
    if (child?.type !== 'element' || child.tagName !== 'code') return <pre>{children}</pre>
    const text = child.children[0]
    const source = text?.type === 'text' ? text.value : ''
    const classes = child.properties.className
    const tokens = Array.isArray(classes) ? classes.map(String) : []
    if (tokens.includes('math-display'))
      return <Formula tex={source} raw={String(node?.properties['data-tex'] ?? source)} display />
    const language = tokens.find((token) => token.startsWith('language-'))?.slice(9) ?? ''
    // mdast-util-to-hast appends one newline after every non-empty code block.
    return <CodeBlock language={language} code={source.replace(/\n$/, '')} />
  },
  code({ node, className, children }) {
    return className?.includes('math-inline') ? (
      <Formula tex={String(children)} raw={String(node?.properties['data-tex'] ?? children)} />
    ) : (
      <code>{children}</code>
    )
  },
  table: ({ children }) => (
    <div className="md-table" tabIndex={0}>
      <table>{children}</table>
    </div>
  ),
  // Historical and model-authored Markdown may contain tracking URLs. Never fetch them.
  img: ({ alt, src }) => (
    <span className="md-link">
      {alt || '图片'}
      {src && '（' + src + '）'}
    </span>
  ),
  a: ({ href, children }) => (
    <span className="md-link" title={href}>
      {children}
      {href && href !== children && '（' + href + '）'}
    </span>
  )
}

const MarkdownBlock = memo(function MarkdownBlock({ text }: { text: string }) {
  return (
    <ReactMarkdown remarkPlugins={markdownPlugins} components={components}>
      {text}
    </ReactMarkdown>
  )
})

export const Markdown = memo(function Markdown({ source, runnable = false }: { source: string; runnable?: boolean }) {
  const split = useMemo(createMarkdownBlocks, [])
  return (
    <div className="rs-markdown">
      <Runnable value={runnable}>
        {split(source).map((text, i) => (
          <MarkdownBlock key={i} text={text} />
        ))}
      </Runnable>
    </div>
  )
})
