FROM ubuntu@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
RUN sed -i 's/^Components:.*/Components: main/' /etc/apt/sources.list.d/ubuntu.sources && apt-get -o Acquire::Retries=3 update && apt-get install -y --no-install-recommends ca-certificates libgomp1 libcurl4t64 libstdc++6 && rm -rf /var/lib/apt/lists/*
COPY runtime.tar.gz /tmp/runtime.tar.gz
RUN echo "59087e9af2e630a53bc41949c297b69a34d8c2b5aa6b60e1aa1fe11804d0a76b  /tmp/runtime.tar.gz" | sha256sum --check && mkdir /opt/llama && tar -xzf /tmp/runtime.tar.gz -C /opt/llama --strip-components=1 && rm /tmp/runtime.tar.gz
ENV LD_LIBRARY_PATH=/opt/llama
USER 65534:65534
ENTRYPOINT ["/opt/llama/llama-server"]
CMD ["--model","/models/model.gguf","--alias","local-cpu-model","--host","0.0.0.0","--port","8080","--ctx-size","4096","--n-gpu-layers","0","--parallel","1","--threads","4","--offline","--no-ui-mcp-proxy","--no-webui","--chat-template-kwargs","{\"enable_thinking\":false}"]
