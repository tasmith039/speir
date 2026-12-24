# Used twice by compose.yml: for the processor and for the app. Built from the top of the repository.
FROM node:24-slim
WORKDIR /speir/examples/files
COPY examples/files/package.json examples/files/package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts && mkdir /originals && chown node /originals
COPY node/src /speir/node/src
COPY examples/files ./
USER node
