import { shuffle } from 'es-toolkit'
import i18n from 'i18next'

import manifest from '../../../resources/data/painting-templates/catalog.json'
import en from '../../../resources/data/painting-templates/locales/en-us.json'
import zh from '../../../resources/data/painting-templates/locales/zh-cn.json'

const previews = import.meta.glob<string>('../../../resources/data/painting-templates/images/*.webp', {
  query: '?url',
  import: 'default',
  eager: true
})
const templates = shuffle(manifest).map((id) => ({
  id,
  imageUrl: previews['../../../resources/data/painting-templates/images/' + id + '.webp']
}))

function localized(text: Record<string, { label: string; prompt: string }>) {
  return templates.map((template) => ({ ...template, ...text[template.id] }))
}

const chinese = localized(zh)
const english = localized(en)

export function paintingTemplates() {
  return (i18n.resolvedLanguage ?? i18n.language)?.toLowerCase() === 'zh-cn' ? chinese : english
}
