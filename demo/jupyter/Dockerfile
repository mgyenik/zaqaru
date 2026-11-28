FROM python:3.12-slim
COPY requirements.txt /tmp/requirements.txt
RUN pip install --no-cache-dir -r /tmp/requirements.txt
WORKDIR /notebooks
COPY Welcome.ipynb /notebooks/Welcome.ipynb
COPY jupyter_server_config.py /root/.jupyter/jupyter_server_config.py
COPY ipython_kernel_config.py /root/.ipython/profile_default/ipython_kernel_config.py
EXPOSE 8888
CMD ["jupyter", "notebook", "--no-browser", "--allow-root"]
