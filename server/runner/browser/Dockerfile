# Local opt-in verification sidecar. No workspace, credentials or host mounts.
FROM node:22-alpine
WORKDIR /opt/browser
RUN apk add --no-cache chromium-headless-shell font-dejavu \
 && npm install --no-audit --no-fund --ignore-scripts playwright-core@1.66.0 \
 && npm cache clean --force \
 && find /usr -type f -name '*headless*' \
 && command -v chromium-headless-shell
USER node
ENTRYPOINT ["node", "/opt/browser/verify.cjs"]
COPY verify.cjs /opt/browser/verify.cjs
