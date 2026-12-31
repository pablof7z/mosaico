const setupPrompt =
  'Go to https://mosaico.sh/SETUP.md and follow the instructions.';

function wireCopyButtons() {
  const buttons =
    typeof document.querySelectorAll === 'function'
      ? Array.from(document.querySelectorAll('[data-copy-setup]'))
      : [document.querySelector('[data-copy-setup]')].filter(Boolean);

  const statuses =
    typeof document.querySelectorAll === 'function'
      ? Array.from(document.querySelectorAll('[data-copy-status]'))
      : [document.querySelector('[data-copy-status]')].filter(Boolean);

  buttons.forEach((button, index) => {
    const status = statuses[index] || statuses[0];

    button.addEventListener('click', async () => {
      button.disabled = true;
      if (status) {
        status.textContent = 'Copying setup prompt...';
      }

      try {
        await navigator.clipboard.writeText(setupPrompt);
        button.textContent = 'Copied';
        if (status) {
          status.textContent = 'Paste the prompt into your coding agent.';
        }
      } catch {
        button.textContent = 'Copy setup prompt';
        if (status) {
          status.textContent = `Copy this: ${setupPrompt}`;
        }
      } finally {
        button.disabled = false;
      }
    });
  });
}

function wireTabGroup(tabAttr, panelAttr) {
  if (typeof document.querySelectorAll !== 'function') {
    return;
  }

  const tabs = Array.from(document.querySelectorAll(`[${tabAttr}]`));
  const panels = Array.from(document.querySelectorAll(`[${panelAttr}]`));
  if (!tabs.length || !panels.length) {
    return;
  }

  function activate(targetId) {
    tabs.forEach((tab) => {
      const selected = tab.getAttribute(tabAttr) === targetId;
      tab.setAttribute('aria-selected', selected ? 'true' : 'false');
      tab.tabIndex = selected ? 0 : -1;
    });

    panels.forEach((panel) => {
      const selected = panel.getAttribute(panelAttr) === targetId;
      panel.hidden = !selected;
    });
  }

  tabs.forEach((tab, index) => {
    tab.addEventListener('click', () => {
      activate(tab.getAttribute(tabAttr));
    });

    tab.addEventListener('keydown', (event) => {
      let nextIndex = null;
      if (event.key === 'ArrowRight') {
        nextIndex = (index + 1) % tabs.length;
      } else if (event.key === 'ArrowLeft') {
        nextIndex = (index - 1 + tabs.length) % tabs.length;
      } else if (event.key === 'Home') {
        nextIndex = 0;
      } else if (event.key === 'End') {
        nextIndex = tabs.length - 1;
      }

      if (nextIndex !== null) {
        event.preventDefault();
        const nextTab = tabs[nextIndex];
        activate(nextTab.getAttribute(tabAttr));
        nextTab.focus();
      }
    });
  });
}

wireCopyButtons();
wireTabGroup('data-xml-tab', 'data-xml-panel');
wireTabGroup('data-story-tab', 'data-story-panel');
