# Used twice by compose.yml: for the processor and for the app. Built from the top of the repository.
# LibreDWG, to see AutoCAD's .dwg files. It has no package, so this builds it, which takes a few minutes the first time.
FROM node:24-slim AS dwg
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev make pkg-config curl ca-certificates xz-utils
WORKDIR /libredwg
RUN curl -fsSLo source.tar.xz https://github.com/LibreDWG/libredwg/releases/download/0.15/libredwg-0.15.tar.xz \
 && echo "fa24ad4798fcb68ac3432bc6658f037a58d094bde764fa2ca32d86a25266b48d  source.tar.xz" | sha256sum -c \
 && tar -xJf source.tar.xz --strip-components=1 \
 && ./configure --disable-shared --disable-bindings --disable-python CFLAGS="-O1 -w" >/dev/null \
 && make -s -j"$(nproc)" -C src && make -s -C programs dwg2dxf && strip programs/dwg2dxf

# Everything else. `target: plain` stops here, for when there are no .dwg files.
FROM node:24-slim AS plain
WORKDIR /speir/examples/files
COPY examples/files/package.json examples/files/package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts && mkdir /originals && chown node /originals
COPY node/src /speir/node/src
COPY examples/files ./
COPY examples/explained ../explained
USER node

FROM plain
COPY --from=dwg /libredwg/programs/dwg2dxf /usr/local/bin/
