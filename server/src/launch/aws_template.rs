//! The CloudFormation template behind the AWS target. The launch host serves it at
//! `/launch/aws-template.yaml`, and the operator uploads that file to S3 once: a quick-create
//! link takes a template only from S3 (`TANGENT_LAUNCH_AWS_TEMPLATE_URL`).
//!
//! One t4g.small in a network of its own with no inbound port (the server reaches people through
//! its own Cloudflare tunnel), its data on a separate encrypted gp3 volume mounted at
//! `/var/lib/tangent` (the container's `/data`), snapshotted nightly by Data Lifecycle Manager
//! (seven kept) and when the stack is deleted, and a nightly systemd timer that pulls the newest
//! image. Kept as text, as a person reviewing the stack reads it.

pub fn template() -> &'static str {
    TEMPLATE
}

const TEMPLATE: &str = r##"AWSTemplateFormatVersion: '2010-09-09'
Description: >-
  A Tangent team server. One small Graviton instance in a network of its own, with no inbound port: it reaches people
  through its own Cloudflare tunnel. Its data lives on a separate disk, snapshotted every night.

Metadata:
  AWS::CloudFormation::Interface:
    ParameterGroups:
      - Label:
          default: Filled in by the launch page
        Parameters: [LaunchUrl, LaunchCode, Image]
      - Label:
          default: Size
        Parameters: [InstanceType]
    ParameterLabels:
      LaunchUrl:
        default: Launch page
      LaunchCode:
        default: Launch code
      Image:
        default: Server image
      InstanceType:
        default: Instance size

Parameters:
  LaunchUrl:
    Type: String
    Description: Where the server collects its settings the first time it starts. Leave as the launch page set it.
    AllowedPattern: '^https?://[A-Za-z0-9._:/-]+$'
  # A plain parameter, not NoEcho: the console does not prefill NoEcho parameters from the link. The code works once,
  # and the server spends it within minutes of starting.
  LaunchCode:
    Type: String
    Description: The one-time code the server claims its launch with. Leave as the launch page set it.
    AllowedPattern: '^[A-Za-z0-9_-]+$'
  Image:
    Type: String
    Default: ghcr.io/mrfruitdude/tangent-server:latest
    Description: The Tangent server image (multi-arch; this stack runs arm64).
    AllowedPattern: '^[a-z0-9][a-z0-9._/:@-]*$'
  InstanceType:
    Type: String
    Default: t4g.small
    AllowedValues: [t4g.small, t4g.medium]
    Description: t4g.small suits a team of a few dozen; t4g.medium doubles the memory.

Resources:
  # A network of its own: some accounts have no default VPC, and nothing here should share one with other work.
  Vpc:
    Type: AWS::EC2::VPC
    Properties:
      CidrBlock: 10.42.0.0/16
      EnableDnsSupport: true
      EnableDnsHostnames: true
      Tags:
        - Key: Name
          Value: !Ref AWS::StackName
        - Key: tangent-launch
          Value: !Ref AWS::StackName

  InternetGateway:
    Type: AWS::EC2::InternetGateway
    Properties:
      Tags:
        - Key: tangent-launch
          Value: !Ref AWS::StackName

  GatewayAttachment:
    Type: AWS::EC2::VPCGatewayAttachment
    Properties:
      VpcId: !Ref Vpc
      InternetGatewayId: !Ref InternetGateway

  # Public so the instance reaches the internet without a NAT gateway, which would cost more than the instance.
  # The security group below still lets nothing in.
  Subnet:
    Type: AWS::EC2::Subnet
    Properties:
      VpcId: !Ref Vpc
      CidrBlock: 10.42.0.0/24
      AvailabilityZone: !Select [0, !GetAZs '']
      MapPublicIpOnLaunch: true
      Tags:
        - Key: tangent-launch
          Value: !Ref AWS::StackName

  RouteTable:
    Type: AWS::EC2::RouteTable
    Properties:
      VpcId: !Ref Vpc
      Tags:
        - Key: tangent-launch
          Value: !Ref AWS::StackName

  DefaultRoute:
    Type: AWS::EC2::Route
    DependsOn: GatewayAttachment
    Properties:
      RouteTableId: !Ref RouteTable
      DestinationCidrBlock: 0.0.0.0/0
      GatewayId: !Ref InternetGateway

  SubnetRouteTableAssociation:
    Type: AWS::EC2::SubnetRouteTableAssociation
    Properties:
      SubnetId: !Ref Subnet
      RouteTableId: !Ref RouteTable

  # No ingress rule at all: the server is reached only through the tunnel it opens outwards.
  SecurityGroup:
    Type: AWS::EC2::SecurityGroup
    Properties:
      GroupDescription: Tangent team server, outbound only
      VpcId: !Ref Vpc
      SecurityGroupEgress:
        - IpProtocol: '-1'
          CidrIp: 0.0.0.0/0
      Tags:
        - Key: tangent-launch
          Value: !Ref AWS::StackName

  # The team's data, apart from the instance so replacing the instance keeps it, and snapshotted when the stack is
  # deleted. The tangent-backup tag is what the nightly snapshot policy looks for.
  DataVolume:
    Type: AWS::EC2::Volume
    DeletionPolicy: Snapshot
    UpdateReplacePolicy: Snapshot
    Properties:
      AvailabilityZone: !GetAtt Subnet.AvailabilityZone
      Size: 10
      VolumeType: gp3
      Encrypted: true
      Tags:
        - Key: Name
          Value: !Sub '${AWS::StackName}-data'
        - Key: tangent-launch
          Value: !Ref AWS::StackName
        - Key: tangent-backup
          Value: !Ref AWS::StackName

  Instance:
    Type: AWS::EC2::Instance
    # The route out has to be there before the first boot, which pulls the image.
    DependsOn: [DefaultRoute, SubnetRouteTableAssociation]
    Properties:
      ImageId: '{{resolve:ssm:/aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-arm64}}'
      InstanceType: !Ref InstanceType
      SubnetId: !Ref Subnet
      SecurityGroupIds:
        - !Ref SecurityGroup
      # IMDSv2 only, and one hop, so a container on the instance cannot reach the metadata service.
      MetadataOptions:
        HttpEndpoint: enabled
        HttpTokens: required
        HttpPutResponseHopLimit: 1
      # Room for Docker images, which live on the root disk; the team's data does not.
      BlockDeviceMappings:
        - DeviceName: /dev/xvda
          Ebs:
            VolumeSize: 12
            VolumeType: gp3
            Encrypted: true
            DeleteOnTermination: true
      Tags:
        - Key: Name
          Value: !Ref AWS::StackName
        - Key: tangent-launch
          Value: !Ref AWS::StackName
      UserData:
        Fn::Base64: !Sub |
          #!/bin/bash
          set -euo pipefail
          exec > >(tee -a /var/log/tangent-setup.log) 2>&1
          # User data runs once, so a network hiccup while installing must not leave a half-built server.
          retry() { for attempt in 1 2 3 4 5 6 7 8 9 10; do "$@" && return 0; sleep 15; done; return 1; }

          # The data disk: attached after the instance starts, and named by its volume id on Nitro (an NVMe device
          # whose serial is the id without its dash), so wait for it and look it up rather than assume a name.
          volume_serial=$(echo '${DataVolume}' | tr -d -)
          device=''
          for attempt in $(seq 1 120); do
            for candidate in "/dev/disk/by-id/nvme-Amazon_Elastic_Block_Store_$volume_serial" /dev/sdf /dev/xvdf; do
              if [ -b "$candidate" ]; then device=$(readlink -f "$candidate"); break 2; fi
            done
            name=$(lsblk -dn -o NAME,SERIAL | awk -v serial="$volume_serial" '$2 == serial { print $1 }')
            if [ -n "$name" ] && [ -b "/dev/$name" ]; then device="/dev/$name"; break; fi
            sleep 5
          done
          if [ -z "$device" ]; then echo "The data disk never appeared."; exit 1; fi

          # Format only a disk with no filesystem yet: after an instance replacement it already holds the team's data.
          if [ -z "$(blkid -p -o value -s TYPE "$device" || true)" ]; then
            mkfs.xfs "$device"
            udevadm settle
          fi
          mkdir -p /var/lib/tangent
          uuid=$(blkid -p -o value -s UUID "$device")
          if ! grep -q "$uuid" /etc/fstab; then
            echo "UUID=$uuid /var/lib/tangent xfs defaults,nofail 0 2" >> /etc/fstab
          fi
          mount -a
          # The server runs as uid 10001 in its container (Dockerfile), so its data directory is that user's.
          chown 10001:10001 /var/lib/tangent

          retry dnf install -y docker
          systemctl enable --now docker

          # What the container starts with, kept where only root reads it, for the first start and every update.
          install -d -m 700 /etc/tangent
          cat > /etc/tangent/launch.env <<'ENV'
          TANGENT_LAUNCH_URL='${LaunchUrl}'
          TANGENT_LAUNCH_CODE='${LaunchCode}'
          TANGENT_IMAGE='${Image}'
          ENV
          chmod 600 /etc/tangent/launch.env

          cat > /usr/local/bin/tangent-run <<'RUN'
          #!/bin/bash
          set -euo pipefail
          set -a
          . /etc/tangent/launch.env
          set +a
          docker run -d --name tangent --restart unless-stopped -v /var/lib/tangent:/data -e TANGENT_LAUNCH_URL -e TANGENT_LAUNCH_CODE "$TANGENT_IMAGE"
          RUN
          chmod 700 /usr/local/bin/tangent-run

          # The nightly update: the newest image, started again on the same data, only when the image changed.
          cat > /usr/local/bin/tangent-update <<'UPDATE'
          #!/bin/bash
          set -euo pipefail
          . /etc/tangent/launch.env
          docker pull "$TANGENT_IMAGE" >/dev/null
          running=$(docker inspect --format '{{.Image}}' tangent 2>/dev/null || true)
          newest=$(docker image inspect --format '{{.Id}}' "$TANGENT_IMAGE")
          if [ "$running" != "$newest" ]; then
            docker rm -f tangent >/dev/null 2>&1 || true
            /usr/local/bin/tangent-run >/dev/null
          fi
          docker image prune -f >/dev/null
          UPDATE
          chmod 700 /usr/local/bin/tangent-update

          cat > /etc/systemd/system/tangent-update.service <<'UNIT'
          [Unit]
          Description=Update the Tangent team server
          After=docker.service
          Requires=docker.service

          [Service]
          Type=oneshot
          ExecStart=/usr/local/bin/tangent-update
          UNIT

          cat > /etc/systemd/system/tangent-update.timer <<'UNIT'
          [Unit]
          Description=Update the Tangent team server every night

          [Timer]
          OnCalendar=*-*-* 04:00:00
          RandomizedDelaySec=1h
          Persistent=true

          [Install]
          WantedBy=timers.target
          UNIT

          systemctl daemon-reload
          systemctl enable --now tangent-update.timer

          . /etc/tangent/launch.env
          retry docker pull "$TANGENT_IMAGE"
          if ! docker inspect tangent >/dev/null 2>&1; then
            /usr/local/bin/tangent-run
          fi

  DataVolumeAttachment:
    Type: AWS::EC2::VolumeAttachment
    Properties:
      InstanceId: !Ref Instance
      VolumeId: !Ref DataVolume
      Device: /dev/sdf

  # Lets Data Lifecycle Manager take and delete the snapshots. Creating a role is why the console asks the person to
  # tick "I acknowledge that AWS CloudFormation might create IAM resources" before Create.
  SnapshotRole:
    Type: AWS::IAM::Role
    Properties:
      AssumeRolePolicyDocument:
        Version: '2012-10-17'
        Statement:
          - Effect: Allow
            Principal:
              Service: dlm.amazonaws.com
            Action: sts:AssumeRole
      ManagedPolicyArns:
        - !Sub 'arn:${AWS::Partition}:iam::aws:policy/service-role/AWSDataLifecycleManagerServiceRole'
      Tags:
        - Key: tangent-launch
          Value: !Ref AWS::StackName

  # A snapshot of the data disk every night, the newest seven kept.
  SnapshotPolicy:
    Type: AWS::DLM::LifecyclePolicy
    Properties:
      Description: !Sub 'Nightly snapshots of ${AWS::StackName} data'
      State: ENABLED
      ExecutionRoleArn: !GetAtt SnapshotRole.Arn
      PolicyDetails:
        PolicyType: EBS_SNAPSHOT_MANAGEMENT
        ResourceTypes: [VOLUME]
        TargetTags:
          - Key: tangent-backup
            Value: !Ref AWS::StackName
        Schedules:
          - Name: Nightly
            CreateRule:
              Interval: 24
              IntervalUnit: HOURS
              Times: ['03:00']
            RetainRule:
              Count: 7
            CopyTags: true
      Tags:
        - Key: tangent-launch
          Value: !Ref AWS::StackName

Outputs:
  InstanceId:
    Description: The instance running the team server
    Value: !Ref Instance
"##;
