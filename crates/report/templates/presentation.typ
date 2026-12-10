// SPDX-License-Identifier: GPL-3.0-or-later
// SolarCraft customer presentation template: one landscape slide per section.
#let d = json("data.json")
#let s = d.s
#let brand = d.at("brand", default: (:))
#let teal = if brand.at("primary", default: none) != none { rgb(brand.primary) } else { rgb("#0f5c63") }
#let ink = rgb("#1f2937")
#let muted = rgb("#6b7280")
#let rule = rgb("#e5e7eb")
#let tile = rgb("#f3f7f7")

#set document(title: d.title + " — " + d.project_name, author: d.designer, keywords: ("SolarCraft", "photovoltaic"))
#set text(font: "Source Sans 3", size: 16pt, fill: ink, lang: d.lang)
#set par(justify: false, leading: 0.65em)

#let logo = brand.at("logo_file", default: none)
#let company = brand.at("company_name", default: "")

#let footer-line = context [
  #set text(size: 10pt, fill: muted)
  #if company != "" [#company · ]#d.footer #h(1fr) #counter(page).display() / #counter(page).final().first()
]

#let kpi-grid(items) = {
  let cols = calc.min(items.len(), 4)
  grid(columns: (1fr,) * cols, gutter: 14pt, ..items.map(k => block(fill: tile, radius: 6pt, inset: 14pt, width: 100%)[
    #text(size: 12pt, fill: muted, k.label) \
    #text(size: 28pt, weight: "bold", fill: teal, k.value) #text(size: 13pt, fill: muted, k.unit)
  ]))
}

#let slide-table(b) = {
  let n = b.rows.first().len()
  let cells = ()
  if b.header.len() > 0 { cells.push(table.header(..b.header.map(h => text(weight: "semibold", size: 12pt, fill: muted, h)))) }
  for r in b.rows { for c in r { cells.push(c) } }
  table(columns: if n == 2 { (0.5fr, 1fr) } else { (1.8fr,) + range(n - 1).map(_ => 1fr) },
    stroke: (x, y) => (bottom: 0.4pt + rule), inset: (x: 6pt, y: 6pt), align: (x, y) => if x == 0 { left } else { right }, ..cells)
}

#for (index, sec) in d.contents.enumerate() {
  if sec.id == "cover" {
    page(paper: "presentation-16-9", margin: 18mm, fill: teal, footer: none)[
      #set text(fill: white)
      #if logo != none [#align(right, block(fill: white, radius: 4pt, inset: 6pt, image(logo, height: 20mm)))] else [#v(8mm)]
      #v(1fr)
      #text(size: 14pt, weight: "semibold", upper(if company != "" { company } else { "SolarCraft" }))
      #v(4pt)
      #text(size: 38pt, weight: "bold", sec.title)
      #for b in sec.blocks.filter(b => b.kind == "text") [
        #v(2pt) #text(size: 16pt, b.text)
      ]
      #v(1fr)
      #for b in sec.blocks.filter(b => b.kind == "kpis") {
        grid(columns: (1fr,) * calc.min(b.items.len(), 4), gutter: 12pt, ..b.items.map(k => block(stroke: 0.8pt + white, radius: 6pt, inset: 12pt, width: 100%)[
          #text(size: 11pt, k.label) \
          #text(size: 24pt, weight: "bold", k.value) #text(size: 12pt, k.unit)
        ]))
      }
    ]
  } else {
    page(paper: "presentation-16-9", margin: (x: 18mm, top: 16mm, bottom: 16mm), footer: footer-line)[
      #text(size: 28pt, weight: "bold", fill: teal, sec.title)
      #v(-4pt)
      #line(length: 100%, stroke: 1.2pt + teal)
      #v(6pt)
      #for b in sec.blocks [
        #if b.kind == "kpis" [
          #kpi-grid(b.items)
          #v(8pt)
        ] else if b.kind == "text" [
          #text(size: 12pt, fill: muted, b.text)
          #v(4pt)
        ] else if b.kind == "table" [
          #slide-table(b)
          #v(6pt)
        ] else if b.kind == "figure" [
          #block(breakable: false)[
            #if b.caption != "" [#text(size: 13pt, weight: "semibold")[#b.caption] #v(2pt)]
            #image(b.file, width: 100%, height: if sec.blocks.filter(x => x.kind == "figure").len() > 1 { 32% } else { 58% }, fit: "contain")
          ]
        ]
      ]
    ]
  }
}
