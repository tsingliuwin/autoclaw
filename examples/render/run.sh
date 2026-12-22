#!/bin/sh
# Renders every example in templates/ into output/ with the program's own
# `autoclaw render` command.
#
#   autoclaw=<path to the executable> sh examples/render/run.sh
#
# `autoclaw` is looked up on PATH when the variable is not set.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
autoclaw=${autoclaw:-autoclaw}
cd "$here"
mkdir -p output
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

render() {
  name=$1
  shift
  if "$autoclaw" render "$@" >/dev/null 2>"$work/$name.err"; then
    echo "[$name] OK"
  else
    echo "[$name] FAILED: $(head -n 1 "$work/$name.err")"
    status=1
  fi
}
status=0

render og-card --html templates/og-card.html --width 1200 --height 630 -o output/og-card.png
render social-post --html templates/social-post.html --width 1080 --height 1080 -o output/social-post.png
render metrics-card --html templates/metrics-card.html --width 1600 --height 900 -o output/metrics-card.png
render weekly-report --html templates/weekly-report.html --pdf --title "服务流量周报 2026-08-31 ~ 09-06" -o output/weekly-report.pdf
render badge-svg --html templates/badge-svg.html --width 560 --height 160 --format svg -o output/badge.svg
render certificate --html templates/certificate.html --width 1414 --height 1000 -o output/certificate.png
render animation --html templates/animation.html --width 480 --height 480 --animation webp --fps 30 --duration 1200 -o output/animation.webp
render emoji --html templates/emoji.html --width 800 --height 300 -o output/emoji.png

# The invoice flows across pages: a purchase order with 60 rows, filled
# into the template's {{ROWS}} placeholder, with a page-number footer.
{
  i=0
  while [ "$i" -lt 60 ]; do
    case $((i % 3)) in
      0) type="A型" ;;
      1) type="B型" ;;
      *) type="C型" ;;
    esac
    sku=$((1000 + i))
    quantity=$(((i + 1) * 12))
    price=$(awk -v n="$quantity" 'BEGIN { printf "%.2f", n * 87.5 }')
    printf '  <tr style="border-bottom:1px solid #e2e8f0">\n'
    printf '    <td style="padding:10px 14px">SKU-%s</td>\n' "$sku"
    printf '    <td style="padding:10px 14px">工业级连接器组件 %s</td>\n' "$type"
    printf '    <td style="padding:10px 14px;text-align:right">%s</td>\n' "$quantity"
    printf '    <td style="padding:10px 14px;text-align:right">¥ %s</td>\n' "$price"
    printf '  </tr>\n'
    i=$((i + 1))
  done
} >"$work/rows.html"
awk -v rows="$work/rows.html" '
  /\{\{ROWS\}\}/ { while ((getline line < rows) > 0) print line; next }
  { print }' templates/invoice.html >"$work/invoice.html"
render invoice --html "$work/invoice.html" --pdf --title "采购订单 PO-2026-0903" \
  --footer '<div style="width:100%;text-align:center;font-size:10px;color:#94a3b8">ACME Ltd · 第 <span class="pageNumber"></span> 页,共 <span class="totalPages"></span> 页</div>' \
  -o output/invoice.pdf

exit "$status"
