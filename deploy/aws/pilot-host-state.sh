#!/bin/sh
for p in /opt/fbx/phase /opt/fbx/state; do if [ -e "$p" ]; then echo "$p=true"; else echo "$p=false"; fi; done
if docker volume inspect fbx_postgres >/dev/null 2>&1; then echo fbx_postgres=true; else echo fbx_postgres=false; fi
if docker volume inspect fbx_exchange-data >/dev/null 2>&1; then echo fbx_exchange-data=true; else echo fbx_exchange-data=false; fi
