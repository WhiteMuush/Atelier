.DEFAULT_GOAL := help
.PHONY: help install dry-run lint editor

help: ## List the targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-10s %s\n", $$1, $$2}'

install: ## Install Zed, the settings and the tools
	@bash install.sh

dry-run: ## Show what install would change
	@bash install.sh --dry-run

editor: ## Build the Atelier editor (Zed + dashboard)
	@bash editor/build.sh

lint: ## shellcheck every script
	@shellcheck -x install.sh lib/*.sh editor/build.sh
