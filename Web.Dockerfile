# Files frontend module: one signed ES module, dist/main.js. The image only carries the build output;
# package.py reads dist/main.js and binds its digest into the manifest.
FROM node@sha256:49f7adaf9f1574bc45c20ea317139b39a59d7e758d0e93745e112fd85cb42623 AS build
# The design system is not yet on npm (PRD 0052 D-3). Share.svelte imports it from the platform repository
# at this exact commit, which must equal the platform commit in compat/suite.json; tests/compat.sh checks it
# and overrides it for the latest-platform run.
ARG FP_PLATFORM_COMMIT=0fc29724d05916240c402831aeb5febcc52110dc
RUN git init -q /tmp/platform && \
    git -C /tmp/platform fetch -q --depth 1 https://github.com/fuzzypeanut/fuzzypeanut "$FP_PLATFORM_COMMIT" && \
    test "$(git -C /tmp/platform rev-parse FETCH_HEAD)" = "$FP_PLATFORM_COMMIT" && \
    mkdir -p /src/components && git -C /tmp/platform archive FETCH_HEAD components/design-system/src | tar -x -C /src && \
    rm -rf /tmp/platform
# The module keeps the platform layout (components/files next to components/design-system), so its sources
# stay identical to the platform copy until that copy is removed (PRD 0052 R-7).
WORKDIR /src/components/files
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts && ln -s files/node_modules ../node_modules
COPY tsconfig.json ./
COPY web web
RUN npm run check && npm run build

FROM scratch
COPY --from=build /src/components/files/dist /dist
