c.ServerApp.ip = '0.0.0.0'
c.ServerApp.port = 8888
c.ServerApp.port_retries = 0
c.ServerApp.base_url = '/web/virtual/jupyter/'
c.ServerApp.root_dir = '/notebooks'
# A fixed demo credential used only by the browser's virtual network bridge.
c.IdentityProvider.token = 'zaqaru-demo'
c.ServerApp.jpserver_extensions = {
    'jupyter_lsp': False,
    'jupyter_server_terminals': False,
}
c.ServerApp.terminals_enabled = False
# Trust state, like notebook contents, belongs to this ephemeral instance.
# Avoid filesystem record locks while retaining Jupyter's signature checks.
c.NotebookNotary.db_file = ':memory:'
