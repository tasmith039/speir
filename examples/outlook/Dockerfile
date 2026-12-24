# Used twice by compose.yml: for the processor and for the app. Built from the top of the repository.
FROM node:24-slim
WORKDIR /speir/examples/outlook
COPY examples/outlook/package.json examples/outlook/package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts
COPY node/src /speir/node/src
COPY examples/outlook ./
USER node
