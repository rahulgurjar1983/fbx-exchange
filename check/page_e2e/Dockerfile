FROM mcr.microsoft.com/playwright/python@sha256:330d401ae23c905896a0c26c66c36fc971b621519e7b11b435a8328d7bf6e031
COPY requirements.txt /test/requirements.txt
RUN pip install --no-cache-dir --require-hashes --only-binary=:all: -r /test/requirements.txt
COPY browser.py cache_browser.py clients.py custody_driver.py docs_browser.py feed.py funds_browser.py invite_browser.py layout_browser.py mainnet_browser.py open_browser.py outage_browser.py routes.py staging_browser.py staging_testnet4_browser.py staging_words.py waits.py /test/
