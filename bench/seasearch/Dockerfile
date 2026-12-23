# Native arm64 build of SeaSearch, following upstream ci/Dockerfile (faiss 1.8.0, usearch 2.25.2).
FROM ubuntu:noble AS libs
ENV DEBIAN_FRONTEND=noninteractive
RUN set -eux; apt-get update; \
    apt-get install -y --no-install-recommends curl ca-certificates unzip cmake make pkg-config g++ libopenblas-dev; \
    cd /tmp; curl -fsSL -o faiss.zip https://github.com/facebookresearch/faiss/archive/refs/tags/v1.8.0.zip; \
    unzip -q faiss.zip; cd faiss-1.8.0; \
    cmake -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF -DFAISS_ENABLE_GPU=OFF -DFAISS_ENABLE_C_API=ON -DBUILD_SHARED_LIBS=ON -DFAISS_ENABLE_PYTHON=OFF .; \
    make -C build -j6 faiss faiss_c; make -C build install; \
    install build/c_api/libfaiss_c.so /usr/local/lib/; \
    mkdir -p /usr/local/include/faiss/c_api; cp -r c_api/*.h /usr/local/include/faiss/c_api/; \
    cd /tmp; curl -fsSL -o usearch.deb https://github.com/unum-cloud/USearch/releases/download/v2.25.2/usearch_linux_arm64_2.25.2.deb; \
    apt-get install -y ./usearch.deb; rm -rf /tmp/faiss* /tmp/usearch.deb; ldconfig

FROM libs AS build
COPY --from=golang:1.26 /usr/local/go /usr/local/go
ENV PATH=/usr/local/go/bin:$PATH CGO_ENABLED=1
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
RUN go build -trimpath -ldflags='-s -w' -o /seasearch ./cmd/zincsearch

FROM ubuntu:noble
RUN apt-get update && apt-get install -y --no-install-recommends libopenblas0 libgomp1 libstdc++6 ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /seasearch /usr/local/bin/seasearch
COPY --from=libs /usr/local/lib/ /usr/local/lib/
COPY --from=libs /usr/lib/ /tmp/usrlib/
RUN find /tmp/usrlib -name 'libusearch*' -exec cp -a {} /usr/local/lib/ \; ; rm -rf /tmp/usrlib; ldconfig
WORKDIR /app
ENTRYPOINT ["/usr/local/bin/seasearch"]
