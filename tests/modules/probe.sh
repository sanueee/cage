#!/usr/bin/env bash
# Runs inside the image with every module. Every check states what must work.
set -uo pipefail
failed=0

check() { # description, command...
    local what="$1" out
    shift
    if out="$("$@" 2>&1)"; then
        echo "  pass  $what"
    else
        echo "  FAIL  $what"
        printf '%s\n' "$out" | tail -n 15 | sed 's/^/        /'
        failed=1
    fi
}

cd "$HOME" || exit 1

echo "--- packages from the profile"
check "apt" jq --version
check "pip" python3 -c 'import requests'
check "npm" prettier --version

echo "--- node"
check "node" node --version
check "corepack" corepack --version
check "npm install -g goes to the home folder" bash -c 'npm install -g --no-audit --no-fund semver && semver 1.2.3 && test -x ~/.local/bin/semver'

echo "--- python"
check "pip install goes to the home folder" bash -c 'pip install --no-cache-dir cowsay && python3 -c "import cowsay; assert cowsay.__file__.startswith(\"$HOME\")"'
check "venv" bash -c 'python3 -m venv venv && venv/bin/python -c "import sys; assert sys.prefix != sys.base_prefix"'

echo "--- rust"
check "cargo test" bash -c 'cargo new --lib --vcs none hello && cd hello && cargo test'
check "clippy and rustfmt" bash -c 'cd hello && cargo clippy && cargo fmt --check'
check "cargo install goes to the home folder" bash -c 'cargo new --vcs none tool && cargo install --path tool && command -v tool | grep -q "^$HOME/.cargo/bin/"'

echo "--- go"
check "go test" bash -c 'mkdir -p gohello && cd gohello && go mod init hello && printf "package hello\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) {}\n" > a_test.go && go test ./...'

echo "--- chromium and pdf"
printf '<html><body><p id="x">Hello</p><script>document.getElementById("x").textContent += " from the page"</script></body></html>' > page.html
check "chromium runs a page" bash -c 'timeout 60 chromium --headless --dump-dom "file://$HOME/page.html" | grep -q "Hello from the page"'
check "chromium prints a PDF" bash -c 'timeout 60 chromium --headless --no-pdf-header-footer --print-to-pdf="$HOME/page.pdf" "file://$HOME/page.html"'
check "pdftotext" bash -c 'pdftotext page.pdf - | grep -q "Hello from the page"'
check "pypdf and pdfplumber" python3 -c 'import pypdf, pdfplumber; assert "Hello" in pypdf.PdfReader("page.pdf").pages[0].extract_text()'
check "qpdf" qpdf --check page.pdf

if [ "$failed" = 0 ]; then echo "MODULES PASSED"; else echo "MODULES BROKEN"; fi
exit "$failed"
