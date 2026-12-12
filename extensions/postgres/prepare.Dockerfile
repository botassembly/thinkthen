FROM ubuntu:24.04@sha256:68ee22004a9109b44973313b02ff7b1de250f1de0f5ecb628d73f579aaff33ac
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential bison flex ca-certificates curl pkg-config \
    python3 python3-psycopg2 && rm -rf /var/lib/apt/lists/*
# The source must match its digest in release-downloads.json, not a checksum from the same host.
COPY scripts/release_downloads.py scripts/release-downloads.json /opt/thinkthen-downloads/
WORKDIR /tmp
RUN python3 /opt/thinkthen-downloads/release_downloads.py https://ftp.postgresql.org/pub/source/v18.6/postgresql-18.6.tar.bz2 postgres.tar.bz2 \
    && tar xf postgres.tar.bz2 && cd postgresql-18.6 \
    && ./configure --prefix=/opt/thinkthen-pg18 --without-readline --without-zlib --without-icu \
    && make -j4 && make install \
    && cd / && rm -rf /tmp/postgresql-18.6 /tmp/postgres.tar.bz2
ENV PATH="/opt/thinkthen-pg18/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
