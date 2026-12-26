#!/bin/bash
podman build -t registry.gskraft.com/searchmcp:latest .
podman push registry.gskraft.com/searchmcp:latest
