#!/usr/bin/env bash
set -u
cd "$(dirname "$0")/pdf"
UA='Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36'
cat > urls.txt <<'EOF'
https://www.frontiersin.org/journals/environmental-science/articles/10.3389/fenvs.2026.1914024/pdf
https://efb-greenroof.eu/wp-content/uploads/2016/12/thermal-performance-of-green-roofs.pdf
https://essd.copernicus.org/articles/16/2351/2024/essd-16-2351-2024.pdf
https://www.cuhk.edu.hk/research/SED/publication/Morakinyo%20et.al_2017_ENB_1.pdf
https://academicjournals.org/journal/SRE/article-full-text-pdf/924814932719.pdf
https://vuir.vu.edu.au/45488/1/water-14-00068.pdf
https://zavit.org.il/wp-content/uploads/2015/04/Jaffal-et-al.-2011-green-roofs-energy.pdf
https://vuir.vu.edu.au/47464/1/land-12-02105-v2.pdf
https://www.gasparatos-lab.org/uploads/7/6/6/1/76614589/1-s2.0-s2212095524003304-main.pdf
https://epdmroofs.org/wp-content/uploads/2018/04/sproul-et-al_economic-comparison-of-white-green-and-black-flat-roofs-in-the-us.pdf
EOF
n=0
while IFS= read -r url; do
  n=$((n+1))
  out=$(printf "p%02d.pdf" "$n")
  code=$(curl -sSL --max-time 120 -A "$UA" \
    -H 'Accept: application/pdf,text/html;q=0.9,*/*;q=0.8' \
    -H 'Accept-Language: en-US,en;q=0.9' \
    -e 'https://www.google.com/' \
    -o "$out" -w '%{http_code} %{content_type} %{size_download}' "$url")
  head -c 5 "$out" | tr -d '\0' > /tmp/hdr_check_$n
  hdr=$(head -c 5 "$out")
  printf 'p%02d http=%s hdr=%s\n' "$n" "$code" "${hdr//$'\n'/ }"
done < urls.txt
